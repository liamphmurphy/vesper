//! Embedded VM control services. A Node Link frame redeems one local
//! request. Credentials, cancellation handles and the reply channel never
//! enter the wire format or the reconnect buffer.
use super::checkpoint::LiveChatCheckpoint;
use super::pr_gates::PrGateTier2Cache;
use super::runner_lifecycle::Runner;
use super::services::TurnEnvironment;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::core::TurnResult;
use vesper_proto::runner_node::{
    EmbeddedTurnOperation as Op, EmbeddedTurnRequest, PreparedTurnSpec, TurnJobKind,
    TurnJobRequest, TurnJobResult,
};

type Env = HashMap<String, String>;
type SendFrame = fn(EmbeddedTurnRequest) -> bool;
struct Pending {
    node: &'static str,
    request: EmbeddedTurnRequest,
    commands: mpsc::UnboundedSender<Command>,
    command: Command,
    ready: oneshot::Sender<()>,
}
static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(Default::default);
struct Ticket(String);
impl Drop for Ticket {
    fn drop(&mut self) {
        PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// Never block the WebSocket reader on setup, gates or a checkpoint.
pub fn dispatch(node: &str, request: EmbeddedTurnRequest, owns: impl FnOnce(&str, &str) -> bool) {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if pending
        .get(&request.ticket)
        .is_none_or(|e| e.node != node || e.request != request)
    {
        return;
    }
    let Some(entry) = pending.remove(&request.ticket) else {
        return;
    };
    drop(pending);
    if let Op::Start { turn_id } | Op::Finish { turn_id } = &request.operation
        && !owns(turn_id, &request.run_id)
    {
        return;
    }
    if entry.commands.send(entry.command).is_ok() {
        let _ = entry.ready.send(());
    }
}

pub struct ControlClient {
    node: &'static str,
    send: SendFrame,
    commands: mpsc::UnboundedSender<Command>,
    turn_envs: TurnEnvMap,
}
pub struct Launch {
    pub env: Env,
    pub networks: Vec<String>,
    pub sensitive: Vec<String>,
    pub session: Session,
}
pub struct Session {
    finish: oneshot::Sender<Finish>,
    run_id: Uuid,
    turn_id: String,
}
struct Finish {
    parsed: TurnResult,
    failed: bool,
    code: i32,
    nix_manifest: Option<Vec<u8>>,
    reply: oneshot::Sender<(Vec<u8>, LiveChatCheckpoint)>,
}
struct Start {
    run_id: Uuid,
    turn_id: String,
    seq: i32,
    review: bool,
    env: Env,
    sensitive: Vec<String>,
    reply: oneshot::Sender<Launch>,
}
enum Command {
    Start(Start, CancellationToken),
    Finish(Session, Box<Finish>),
    Job(
        TurnJobRequest,
        CancellationToken,
        oneshot::Sender<TurnJobResult>,
    ),
}

const CLOSED: &str = "embedded control service unavailable";
impl ControlClient {
    pub fn connect(runner: Arc<Runner>, node: &'static str, send: SendFrame) -> Self {
        let (commands, mut rx) = mpsc::unbounded_channel();
        let service = Arc::new(Service {
            runner,
            turn_envs: Default::default(),
            pr_gate_caches: Default::default(),
        });
        let turn_envs = service.turn_envs.clone();
        tokio::spawn(async move {
            while let Some(cmd) = rx.recv().await {
                let service = service.clone();
                tokio::spawn(async move {
                    match cmd {
                        Command::Start(start, cancel) => service.start(start, cancel).await,
                        Command::Finish(session, finish) => {
                            let _ = session.finish.send(*finish);
                        }
                        Command::Job(req, cancel, reply) => {
                            let _ = reply.send(service.job(req, cancel).await);
                        }
                    }
                });
            }
        });
        Self {
            node,
            send,
            commands,
            turn_envs,
        }
    }

    async fn submit(&self, command: Command, cancel: &CancellationToken) -> Result<(), String> {
        let (run_id, operation) = match &command {
            Command::Start(s, _) => (
                s.run_id.to_string(),
                Op::Start {
                    turn_id: s.turn_id.clone(),
                },
            ),
            Command::Finish(s, _) => (
                s.run_id.to_string(),
                Op::Finish {
                    turn_id: s.turn_id.clone(),
                },
            ),
            Command::Job(j, ..) => (
                j.run_id.clone(),
                Op::Job {
                    job_id: j.job_id.clone(),
                    kind: j.kind,
                },
            ),
        };
        let ticket = Ticket(Uuid::new_v4().to_string());
        let request = EmbeddedTurnRequest {
            ticket: ticket.0.clone(),
            run_id,
            operation,
        };
        let (ready, rx) = oneshot::channel();
        PENDING.lock().unwrap_or_else(|e| e.into_inner()).insert(
            ticket.0.clone(),
            Pending {
                node: self.node,
                request: request.clone(),
                commands: self.commands.clone(),
                command,
                ready,
            },
        );
        if !(self.send)(request) {
            return Err(CLOSED.into());
        }
        tokio::select! {
            biased;
            result=tokio::time::timeout(std::time::Duration::from_secs(30),rx)=>result.map_err(|_|"embedded request timed out")?.map_err(|_|"turn lease rejected".into()),
            _=cancel.cancelled()=>Err("cancelled".into()),
        }
    }

    pub async fn start(
        &self,
        spec: &PreparedTurnSpec,
        cancel: &CancellationToken,
        env: Env,
        sensitive: Vec<String>,
    ) -> Result<Launch, String> {
        let run_id = Uuid::parse_str(&spec.run_id).map_err(|e| e.to_string())?;
        let (reply, rx) = oneshot::channel();
        let start = Start {
            run_id,
            turn_id: spec.turn_id.clone(),
            seq: spec.seq,
            review: !spec.repo_checkouts.is_empty(),
            env,
            sensitive,
            reply,
        };
        self.submit(Command::Start(start, cancel.clone()), cancel)
            .await?;
        rx.await.map_err(|_| CLOSED.into())
    }

    pub async fn finish(
        &self,
        session: Session,
        cancel: &CancellationToken,
        parsed: &TurnResult,
        failed: bool,
        code: i32,
        nix_manifest: Option<Vec<u8>>,
    ) -> Result<(Vec<u8>, LiveChatCheckpoint), String> {
        let (reply, rx) = oneshot::channel();
        let finish = Finish {
            parsed: parsed.clone(),
            failed,
            code,
            nix_manifest,
            reply,
        };
        self.submit(Command::Finish(session, Box::new(finish)), cancel)
            .await?;
        rx.await.map_err(|_| CLOSED.into())
    }

    pub async fn job(&self, req: TurnJobRequest, cancel: CancellationToken) -> TurnJobResult {
        let mut result = failed_job(&req);
        let (reply, rx) = oneshot::channel();
        if let Err(err) = self
            .submit(Command::Job(req, cancel.clone(), reply), &cancel)
            .await
        {
            result.error = Some(err);
            return result;
        }
        rx.await.unwrap_or(result)
    }

    pub fn parent_environment(&self, id: Uuid) -> Option<Arc<TurnEnvLease>> {
        self.turn_envs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .and_then(std::sync::Weak::upgrade)
    }
}
fn failed_job(req: &TurnJobRequest) -> TurnJobResult {
    TurnJobResult {
        job_id: req.job_id.clone(),
        run_id: req.run_id.clone(),
        kind: req.kind,
        ok: false,
        result: serde_json::Value::Null,
        error: Some(CLOSED.into()),
    }
}

struct Service {
    runner: Arc<Runner>,
    turn_envs: TurnEnvMap,
    pr_gate_caches: Mutex<HashMap<Uuid, Arc<PrGateTier2Cache>>>,
}

type TurnEnvMap = Arc<std::sync::Mutex<HashMap<Uuid, std::sync::Weak<TurnEnvLease>>>>;

/// One test environment shared by its turn and the gate and staging jobs
/// using it. It stops when the last holder drops it, so a push staged just
/// before the turn ended keeps its services until its gates finish.
pub struct TurnEnvLease {
    pub env: Arc<TurnEnvironment>,
}

impl Drop for TurnEnvLease {
    fn drop(&mut self) {
        let env = Arc::clone(&self.env);
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move { env.stop().await });
            }
            Err(_) => tracing::debug!("no runtime to stop a turn test environment"),
        }
    }
}

/// Holds a turn's lease and takes it out of the live-turn map when the turn
/// ends, on every exit path of `execute_turn`.
struct TurnEnvRegistration {
    map: TurnEnvMap,
    run_id: Uuid,
    lease: Arc<TurnEnvLease>,
}

impl TurnEnvRegistration {
    /// Registers `env` as the live environment of `run_id`'s turn.
    fn register(map: &TurnEnvMap, run_id: Uuid, env: Arc<TurnEnvironment>) -> Self {
        let lease = Arc::new(TurnEnvLease { env });
        map.lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(run_id, Arc::downgrade(&lease));
        Self {
            map: Arc::clone(map),
            run_id,
            lease,
        }
    }
}

impl Drop for TurnEnvRegistration {
    fn drop(&mut self) {
        let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if m.get(&self.run_id)
            .is_some_and(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(&self.lease)))
        {
            m.remove(&self.run_id);
        }
        // `self.lease` drops after this; jobs still holding it keep it alive.
    }
}

impl Service {
    fn reset_pr_gate_cache(&self, run_id: Uuid) {
        let mut caches = self
            .pr_gate_caches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        caches.insert(run_id, Arc::new(PrGateTier2Cache::default()));
    }

    /// The environment a PrGate or PushStage job runs against: a share of the
    /// run's live turn environment if there is one, else a job-scoped one.
    /// Either way the job holds the returned lease until it finishes.
    async fn job_environment(
        &self,
        runner: &Arc<Runner>,
        cancel: &CancellationToken,
        run_id: Uuid,
    ) -> Option<Arc<TurnEnvLease>> {
        let live = self
            .turn_envs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&run_id)
            .and_then(std::sync::Weak::upgrade);
        if live.is_some() {
            return live;
        }
        // Unique per job: a re-dispatched job must not reuse (and so tear
        // down) another job's containers and network.
        let suffix = Uuid::new_v4().simple().to_string();
        let key = format!("{run_id}-job-{}", &suffix[..12]);
        runner
            .start_node_job_environment(cancel, run_id, &key)
            .await
            .map(|env| Arc::new(TurnEnvLease { env }))
    }

    fn pr_gate_cache_for(&self, run_id: Uuid) -> Arc<PrGateTier2Cache> {
        let mut caches = self
            .pr_gate_caches
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            caches
                .entry(run_id)
                .or_insert_with(|| Arc::new(PrGateTier2Cache::default())),
        )
    }
    async fn start(&self, start: Start, cancel: CancellationToken) {
        let Start {
            run_id,
            turn_id,
            seq,
            review,
            mut env,
            sensitive,
            reply,
        } = start;
        self.reset_pr_gate_cache(run_id);
        let child = cancel.child_token();
        let _guard = child.clone().drop_guard();
        let key = format!("{run_id}-{seq}");
        let prepared = self
            .runner
            .prepare_node_turn_environment(&child, run_id, &key, &env)
            .await;
        let _registration = prepared
            .environment
            .map(|te| TurnEnvRegistration::register(&self.turn_envs, run_id, te));
        if child.is_cancelled() || reply.is_closed() {
            return;
        }
        env.extend(prepared.env);
        let mut networks = prepared.networks;
        let mut redact: Env = sensitive
            .into_iter()
            .enumerate()
            .map(|(i, v)| (format!("SECRET_{i}"), v))
            .collect();
        let (sidecars, extra) = self
            .runner
            .start_node_turn_sidecars(&child, run_id, &mut env, &mut redact)
            .await;
        for net in extra {
            if !networks.contains(&net) {
                networks.push(net)
            }
        }
        let review = if review {
            Some(
                self.runner
                    .watch_node_turn_code_review(&child, run_id, redact.clone())
                    .await,
            )
        } else {
            None
        };
        let (finish, rx) = oneshot::channel();
        let session = Session {
            run_id,
            turn_id,
            finish,
        };
        if reply
            .send(Launch {
                env,
                networks,
                sensitive: redact.into_values().collect(),
                session,
            })
            .is_err()
        {
            return;
        }
        // Dropping the session on an early executor exit releases the
        // environment and cancels all workers without a final pass.
        let Ok(finish) = rx.await else { return };
        self.runner
            .finish_node_turn_sidecars(sidecars, &finish.parsed)
            .await;
        if let Some(manifest) = &finish.nix_manifest {
            self.runner
                .learn_node_test_env(&cancel, run_id, manifest)
                .await;
        }
        let result = if let Some(review) = review {
            let changes = self
                .runner
                .settle_node_turn_code_review(review, finish.failed, finish.code)
                .await;
            let cp = self.runner.checkpoint_live_chat_turn(&cancel, run_id).await;
            (changes, cp)
        } else {
            Default::default()
        };
        let _ = finish.reply.send(result);
    }

    async fn job(&self, req: TurnJobRequest, cancel: CancellationToken) -> TurnJobResult {
        let mut out = failed_job(&req);
        let Ok(id) = Uuid::parse_str(&req.run_id) else {
            out.error = Some("invalid run id".into());
            return out;
        };
        let cache = Some(self.pr_gate_cache_for(id));
        let op = req
            .payload
            .get("op")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("run");
        let lease = if req.kind == TurnJobKind::PushStage || op == "run" {
            self.job_environment(&self.runner, &cancel, id).await
        } else {
            None
        };
        let env = lease.as_ref().map(|l| l.env.clone());
        match req.kind {
            TurnJobKind::PrGate => {
                let params = req.payload.get("params").unwrap_or(&req.payload);
                match self
                    .runner
                    .execute_pr_gate_job_for_node(&cancel, id, op, params, cache, env)
                    .await
                {
                    Ok(val) => {
                        out.result = val;
                        out.error = None;
                    }
                    Err(err) => out.error = Some(err),
                }
            }
            TurnJobKind::PushStage => {
                let Ok(pr) = Uuid::parse_str(&req.job_id) else {
                    out.error = Some("invalid push request id".into());
                    return out;
                };
                match self
                    .runner
                    .stage_push_request_for_node(&cancel, id, pr, cache, env)
                    .await
                {
                    Ok(o) => {
                        out.result = serde_json::json!({"branch":o.branch,"head_sha":o.head_sha.unwrap_or_default(),"state":o.state,"pr_url":o.pr_url,"already_settled":o.already_settled});
                        out.error = o.error;
                    }
                    Err(err) => out.error = Some(err),
                }
            }
            TurnJobKind::Subagent => out.error = Some("subagents execute on the node".into()),
        }
        out.ok = out.error.is_none();
        out
    }
}
