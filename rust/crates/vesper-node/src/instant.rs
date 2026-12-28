//! Node-local, exclusive checkout of a chat's bidirectional CLI. Only the
//! handshake is retryable. Once run_turn starts, even EOF is ambiguous.
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use sha2::{Digest as _, Sha256};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use vesper_harness::core::{
    Event, Harness, Invocation, Turn, TurnResult, Workspace, hook_environment,
};
use vesper_harness::policy::{PolicyEnv, session_policy, timeout_from};
use vesper_harness::session::{PersistentSession, SessionCallbacks, SessionControl, SessionIo};
use vesper_node_proto::{PreparedTurnSpec, RunnerTurnEvent};

use crate::turn_common::TurnRedactorBuilder;
use crate::{HarnessOutputPump, NodeError, TurnTimer, steered_event};

/// Every parked session stays warm this long: enough for a quick follow-up.
const IDLE: Duration = Duration::from_secs(120);
/// The most recently used sessions stay warm this long, covering the pause
/// while a person reads a reply before answering it.
const LINGER: Duration = Duration::from_secs(600);
/// A parked microVM session keeps its run VM booted, unballooned and
/// unpaused, so only a few may stay past [`IDLE`].
const LINGER_CAPACITY: usize = 3;
const CAPACITY: usize = 8;

/// Drop terminates the process tree. Implementations also reap the process
/// when the child exits on its own, including guest credential cleanup.
pub trait SessionGuard: Send {
    fn alive(&mut self) -> bool;
}

struct Live {
    session: Box<dyn PersistentSession>,
    guard: Box<dyn SessionGuard>,
}

struct Idle {
    prepared: bool,
    live: Live,
    key: [u8; 32],
    session_id: String,
    seq: i32,
    parked: Instant,
}

impl Idle {
    fn new(prepared: bool, live: Live, key: [u8; 32], session_id: String, seq: i32) -> Self {
        Self {
            prepared,
            live,
            key,
            session_id,
            seq,
            parked: Instant::now(),
        }
    }

    fn expires(&self) -> Instant {
        self.parked + LINGER
    }
}

fn lock_trimmed(pool: &Mutex<HashMap<String, Idle>>) -> MutexGuard<'_, HashMap<String, Idle>> {
    let mut entries = pool
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    trim(&mut entries, Instant::now());
    entries
}

/// Drops expired sessions and, past [`IDLE`], all but the
/// [`LINGER_CAPACITY`] most recently parked ones.
fn trim(entries: &mut HashMap<String, Idle>, now: Instant) {
    entries.retain(|_, idle| idle.expires() > now);
    let mut lingering: Vec<_> = entries
        .iter()
        .filter(|(_, idle)| idle.parked + IDLE <= now)
        .map(|(id, idle)| (idle.parked, id.clone()))
        .collect();
    if let Some(excess) = lingering.len().checked_sub(LINGER_CAPACITY) {
        lingering.sort_unstable();
        for (_, id) in &lingering[..excess] {
            entries.remove(id);
        }
    }
}

#[derive(Default, Clone)]
pub struct SessionPool(Arc<Mutex<HashMap<String, Idle>>>);

impl std::fmt::Debug for SessionPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionPool")
    }
}

pub struct SessionTurn<'a> {
    pub spec: &'a PreparedTurnSpec,
    /// False for turn-scoped mounts, credentials or network grants.
    pub reusable: bool,
    pub prepare_only: bool,
    pub adapter: &'a dyn Harness,
    pub ws: &'a Workspace,
    pub turn: &'a Turn,
    pub redactor: TurnRedactorBuilder,
    pub env: BTreeMap<String, String>,
    pub cancel: &'a CancellationToken,
    pub timer: &'a mut TurnTimer,
    pub tx: &'a mpsc::UnboundedSender<RunnerTurnEvent>,
    pub steer: &'a mut mpsc::UnboundedReceiver<String>,
}

pub struct SessionResult {
    pub result: TurnResult,
    pub pump: HarnessOutputPump,
    pub timed_out: bool,
}

enum Update {
    Delta(String),
    Event(Event),
    Context(i64),
    Control(Arc<dyn SessionControl>),
}

impl SessionPool {
    pub fn has_idle(&self, id: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .is_some_and(|i| i.expires() > Instant::now())
    }

    pub fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    pub fn invalidate(&self, run_id: &str) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(run_id);
    }

    fn park(&self, id: String, idle: Idle, cancel: CancellationToken) {
        let (parked, seq) = (idle.parked, idle.seq);
        let mut entries = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if entries.len() >= CAPACITY
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, v)| v.parked)
                .map(|(k, _)| k.clone())
        {
            entries.remove(&oldest);
        }
        entries.insert(id.clone(), idle);
        drop(entries);
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            // Leaving the short window is when this session starts to count
            // against LINGER_CAPACITY, so the oldest lingering one may go.
            let cancelled = tokio::select! {
                () = tokio::time::sleep_until(parked + IDLE) => false,
                () = cancel.cancelled() => true,
            };
            if !cancelled {
                let Some(pool) = weak.upgrade() else { return };
                drop(lock_trimmed(&pool));
                tokio::select! {
                    () = tokio::time::sleep_until(parked + LINGER) => {},
                    () = cancel.cancelled() => {},
                }
            }
            if let Some(pool) = weak.upgrade() {
                let mut entries = lock_trimmed(&pool);
                if entries
                    .get(&id)
                    .is_some_and(|i| i.parked == parked && i.seq == seq)
                {
                    entries.remove(&id);
                }
            }
        });
    }

    /// None means the normal one-shot launch is still safe. The executor
    /// owns sandboxing and file installation for both launch modes.
    pub async fn run<F, Fut>(
        &self,
        input: SessionTurn<'_>,
        spawn: F,
    ) -> Result<Option<SessionResult>, NodeError>
    where
        F: FnOnce(Invocation, BTreeMap<String, String>) -> Fut,
        Fut: Future<Output = Result<(SessionIo, Box<dyn SessionGuard>), NodeError>>,
    {
        let SessionTurn {
            spec,
            reusable,
            prepare_only,
            adapter,
            ws,
            turn,
            redactor,
            mut env,
            cancel,
            timer,
            tx,
            steer,
        } = input;
        if prepare_only && (!reusable || !turn.prompt.is_empty() || spec.warm_prompt.is_some()) {
            return Ok(None);
        }
        let idle = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&spec.run_id);
        if !spec.instant_chat
            || spec.seq <= 0
            || spec.chat_id.is_none()
            || spec.hydrate_from_checkpoint
            || !spec.attachment_digests.is_empty()
            || !turn.images.is_empty()
            || !adapter.capabilities().persistent_sessions
            || ws.token.is_empty()
        {
            return Ok(None);
        }
        let Some(driver) = adapter.as_persistent() else {
            return Ok(None);
        };
        // Never put the first turn's prompt, scratch path or turn ID in
        // the environment of a process which can outlive that turn.
        for k in [
            "VESPER_TURN_ID",
            "VESPER_TURN_PROMPT",
            "VESPER_TURN_PROMPT_FILE",
        ] {
            env.remove(k);
        }
        let live_selection = adapter.capabilities().live_selection;
        let key = fingerprint(spec, ws, &env, live_selection)?;
        let mut init = turn.clone();
        init.prompt.clear();
        let Ok(inv) = driver.session_invocation(ws, &init) else {
            return Ok(None);
        };
        let mut pump = HarnessOutputPump::new(redactor.env(&inv.env).build(), true);
        // The policy call originates on the node, not in the guest.
        let policy_ws = Workspace {
            mcp_url: spec.mcp_url.clone().unwrap_or_default(),
            ..ws.clone()
        };
        let Ok(policy) = hook_environment(&policy_ws) else {
            return Ok(None);
        };
        let check_tool = session_policy(PolicyEnv {
            url: policy.get("VESPER_POLICY_URL").cloned(),
            token: Some(ws.token.clone()),
            subagent_job: String::new(),
            project_dir: (!ws.dir.trim().is_empty()).then(|| ws.dir.trim().to_string()),
            timeout: timeout_from(policy.get("VESPER_POLICY_TIMEOUT_SECS").map(String::as_str)),
        });
        timer.spawn_started();
        let timeout = spec
            .timeout_secs
            .filter(|s| *s > 0)
            .map_or(crate::sandbox::DEFAULT_MAX_RUNTIME, Duration::from_secs);
        let deadline = Instant::now() + timeout;
        let mut warm = None;
        // Drop an incompatible guest before starting another in the same workspace.
        let mut hit = idle.filter(|_| reusable).and_then(|mut idle| {
            (idle.key == key
                && idle.seq.checked_add(1) == Some(spec.seq)
                && (!idle.session_id.is_empty() || idle.seq == 0)
                && idle.session_id == turn.session_id
                && idle.expires() > Instant::now()
                && idle.live.session.alive()
                && idle.live.guard.alive())
            .then_some((idle.live, idle.prepared))
        });
        if live_selection && let Some((live, _)) = hit.as_mut() {
            // The key leaves out the model and effort: move the warm session
            // to this turn's. A session that can't switch is dropped (ending
            // its process) and a fresh one opens with the turn's flags.
            let applied = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(NodeError::Cancelled),
                r = tokio::time::timeout(
                    Duration::from_secs(10),
                    live.session.prepare_model(cancel.clone(), &turn.spec),
                ) => matches!(r, Ok(Ok(()))),
            };
            if !applied {
                hit = None;
            }
        }
        let mut live = if let Some((live, prepared)) = hit {
            timer.session_mode(if prepared { "prepared" } else { "reused" });
            if !prepared && let Some(prompt) = &spec.warm_prompt {
                warm = Some(Turn {
                    prompt: prompt.clone(),
                    ..turn.clone()
                });
            }
            live
        } else {
            env.extend(inv.env.clone());
            let open = async {
                let start = std::time::Instant::now();
                let (io, guard) = spawn(inv, env).await.ok()?;
                let spawned = std::time::Instant::now();
                let mut session = driver
                    .open_session(cancel.clone(), io, ws, &init, SessionCallbacks::default())
                    .await
                    .ok()?;
                let opened = std::time::Instant::now();
                session
                    .prepare_model(cancel.clone(), &init.spec)
                    .await
                    .ok()?;
                timer.session_setup(crate::timing::SessionSetup {
                    process_spawn: spawned.duration_since(start),
                    open_session: opened.duration_since(spawned),
                    initialize: session.initialize_duration(),
                    prepare_model: opened.elapsed(),
                });
                Some(Live { session, guard })
            };
            let opened = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(NodeError::Cancelled),
                r = tokio::time::timeout(timeout.min(Duration::from_secs(10)), open) => r,
            };
            let Ok(Some(live)) = opened else {
                if cancel.is_cancelled() {
                    return Err(NodeError::Cancelled);
                }
                if Instant::now() >= deadline {
                    timer.session_mode("setup_timeout");
                    return Ok(Some(SessionResult {
                        result: TurnResult {
                            is_error: true,
                            error: "turn execution timed out during session setup".into(),
                            ..Default::default()
                        },
                        pump,
                        timed_out: true,
                    }));
                }
                timer.session_mode("fallback");
                let _ = tx.send(RunnerTurnEvent::Lifecycle {
                    state: "session_fallback".into(),
                    detail: Some(
                        "Session setup failed. Starting a single turn with the same harness."
                            .into(),
                    ),
                });
                return Ok(None);
            };
            timer.session_mode(if reusable { "opened" } else { "stream_only" });
            live
        };
        if prepare_only {
            if !cancel.is_cancelled() {
                self.park(
                    spec.run_id.clone(),
                    Idle::new(true, live, key, turn.session_id.clone(), spec.seq - 1),
                    cancel.clone(),
                );
            }
            // No callbacks, control channel, or run_turn for a preparation.
            return Ok(None);
        }
        timer.harness_started();
        if cancel.is_cancelled() {
            return Err(NodeError::Cancelled);
        }
        let (updates, mut rx) = mpsc::unbounded_channel();
        let text = updates.clone();
        let events = updates.clone();
        let context = updates.clone();
        let cb = SessionCallbacks {
            check_tool: Some(check_tool),
            on_text_delta: Some(Arc::new(move |s| {
                let _ = text.send(Update::Delta(s.to_owned()));
            })),
            on_event: Some(Arc::new(move |e| {
                let _ = events.send(Update::Event(e));
            })),
            on_context_tokens: Some(Arc::new(move |n| {
                let _ = context.send(Update::Context(n));
            })),
            on_control: Some(Arc::new(move |c| {
                let _ = updates.send(Update::Control(c));
            })),
            ..Default::default()
        };
        let mut control = None;
        let mut forward = |update, control: &mut Option<Arc<dyn SessionControl>>| {
            let sent = match update {
                Update::Delta(s) => pump.session_delta(&s, tx),
                Update::Event(e) => pump.session_event(e, tx),
                Update::Context(n) => {
                    pump.session_context(n, tx);
                    false
                }
                Update::Control(c) => {
                    *control = Some(c);
                    false
                }
            };
            if sent {
                timer.first_text();
            }
        };
        // Never fall back after this point. A tool may already have run.
        let outcome = {
            let run = live
                .session
                .run_turn(cancel.clone(), warm.as_ref().unwrap_or(turn), cb);
            tokio::pin!(run);
            let mut steers = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err(NodeError::Cancelled),
                    () = tokio::time::sleep_until(deadline) => break None,
                    result = &mut run => break Some(result),
                    Some(update) = rx.recv() => forward(update, &mut control),
                    Some(msg) = steer.recv(), if control.is_some() && steers.is_empty() => {
                        if let Some(ctrl) = control.clone() && !ctrl.external_steer_delivery() {
                            // The session reader must keep polling to receive a steer ACK.
                            steers.spawn(async move { ctrl.steer(&msg).await.ok().map(|_|msg) });
                        }
                    }
                    Some(Ok(Some(msg))) = steers.join_next(), if !steers.is_empty() => {
                        let _ = tx.send(steered_event(&msg));
                    }
                }
            }
        };
        while let Ok(update) = rx.try_recv() {
            forward(update, &mut control);
        }
        if cancel.is_cancelled() {
            return Err(NodeError::Cancelled);
        }
        let timed_out = outcome.is_none();
        let mut result = match outcome {
            Some(Ok(r)) => r,
            Some(Err(e)) => TurnResult {
                is_error: true,
                error: format!("Chat session ended: {e}"),
                ..Default::default()
            },
            None => TurnResult {
                is_error: true,
                error: "turn execution timed out".into(),
                ..Default::default()
            },
        };
        if pump.session_result(&mut result, tx) {
            timer.first_text();
        }
        if reusable
            && !result.is_error
            && !result.usage_limited
            && !result.session_id.is_empty()
            && live.session.alive()
            && live.guard.alive()
        {
            self.park(
                spec.run_id.clone(),
                Idle::new(false, live, key, result.session_id.clone(), spec.seq),
                cancel.clone(),
            );
        }
        Ok(Some(SessionResult {
            result,
            pump,
            timed_out,
        }))
    }
}

/// What a warm session must match to take the turn. With `live_selection`
/// only whether a model and an effort are set counts: the session switches
/// between values, but can't go back to the CLI's default.
fn fingerprint(
    spec: &PreparedTurnSpec,
    ws: &Workspace,
    env: &BTreeMap<String, String>,
    live_selection: bool,
) -> Result<[u8; 32], NodeError> {
    let model = spec.model.as_deref().unwrap_or_default();
    let effort = spec.effort.as_deref().unwrap_or_default();
    let presence = |v: &str| if v.is_empty() { "" } else { "set" };
    let (model, effort) = if live_selection {
        (presence(model), presence(effort))
    } else {
        (model, effort)
    };
    // Plan mode narrows the harness's own sandbox and tools when its process
    // opens, so a warm session can't carry a turn across it.
    let plan_mode = spec
        .harness_options
        .get(vesper_harness::agentdef::OPTION_PLAN_MODE)
        .is_some_and(|v| v == "true");
    let context = (
        (
            &spec.workspace_id,
            &spec.run_id,
            &spec.chat_id,
            &spec.backend,
            model,
            effort,
            &spec.system_append,
            &spec.rules_files,
            &spec.repo_checkouts,
            &spec.checkpoint_branch,
        ),
        (
            &spec.mcp_url,
            &spec.mcp_token,
            &spec.mcp_servers,
            &spec.scopes,
            &spec.policy_mode,
            &spec.isolation,
            spec.approval_wait_secs,
            &spec.nix_packages,
            &spec.nix_flake_ref,
            spec.allow_unfree,
        ),
        (&ws.dir, &ws.mcp_url, env, plan_mode),
    );
    let mut bytes = serde_json::to_vec(&context)?;
    let hash = Sha256::digest(&bytes);
    bytes.fill(0);
    Ok(hash.into())
}

#[cfg(test)]
mod tests;
