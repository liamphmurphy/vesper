//! The Golden Spine: one fast end-to-end test of the path every chat turn
//! takes in `vesper serve` / `vesper app`.
//!
//! The real HTTP router and Node Link endpoint, the real `AppWorkers`
//! dispatcher, and the in-process loopback `NodeLinkClient` running a
//! [`ProcessTurnExecutor`] whose `claude` is the repository's `fake-harness`
//! (its `chat` mode; a prompt `sh: <cmd>` runs `<cmd>` in the workspace and
//! replies with the output). Nothing is mocked between the chat API and the
//! harness process.
//!
//! It pins the cutover regressions that unit tests each missed alone:
//! - a follow-up turn is claimed right away, not after the finished turn's
//!   90s lease (`claim_turn_for_eligible_node`);
//! - the generated `.agents/rules/vesper-*.md` and `.vesper-run/` files don't
//!   make the `clean_worktree` PR gate fail;
//! - an `isolated: true` helper subagent runs in its own git worktree with
//!   `VESPER_SUBAGENT_JOB_ID` set and without the parent's MCP token, so it
//!   can't start subagents of its own;
//! - every turn's transcript reaches the blob store, redacted;
//! - a push requested as a turn's last step is still staged after the turn
//!   settles and its lease is gone (`may_stage_push`);
//! - a persona's connector in the run's resolved spec reaches the harness's
//!   MCP config (`PreparedTurnSpec::mcp_servers`);
//! - a chat turn's instructions carry the person's memory index and the
//!   assistant's playbooks, and a learned skill the person approved lands as
//!   a SKILL.md that doesn't dirty the worktree (`TurnCompiler` parity with
//!   the legacy runner's `chat_instructions`).
//!
//! Disk-budget eviction of Node Link workspaces (`workspace_volume IS NULL`)
//! is pinned by `disk_budget_evicts_node_link_chat_without_workspace_volume`
//! in `vesper-runner`'s `runner_sweep_tests.rs`: it needs a storage backend,
//! not the spine.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::auth::hash_password;
use vesper_core::blob;
use vesper_core::config::BlobConfig;
use vesper_db::testdb;
use vesper_http::{AppState, router};
use vesper_node::{
    NodeError, NodeSandboxMode, ProcessTurnExecutor, ProcessTurnExecutorConfig,
    TurnExecutionContext, TurnExecutor, TurnSettlement,
};
use vesper_node_proto::PreparedTurnSpec;
use vesper_realtime::hub::Hub;
use vesper_runner::runs::chat::{ChatInput, ChatMessageInput};
use vesper_runner::store::subagent_jobs::{CreateSubagentJobParams, create_subagent_job};

use crate::runner_node_cmd::{
    LOOPBACK_APP_NODE_ID, LoopbackNodeLinkHandle, provision_local_loopback_node,
    spawn_loopback_node_link_with_executor,
};
use crate::workers::{AppWorkers, WorkerDeps};

mod instant;
#[path = "golden_spine_tests/multi_node_tests.rs"]
mod multi_node_tests;

/// The whole spine must stay fast; a regression to lease-expiry dispatch
/// (90s) or a stuck turn fails here long before CI times out.
const TURN_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a follow-up turn may wait to be claimed after it was queued.
/// The test dispatcher polls every 250 ms and is also woken by NOTIFY.
const MAX_FOLLOW_UP_CLAIM: Duration = Duration::from_secs(1);

/// The fake harness binary, built once per test binary.
fn fake_harness() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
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

/// A `claude` for the executor: the fake harness under that name (it picks
/// the CLI it plays from argv[0]), started in `chat` mode with `hold` as its
/// hold file (a prompt `held` waits until it exists). A `harness-env` file in
/// `dir` is sourced first, so a test can switch the fake's mode.
fn harness_wrapper(dir: &Path, hold: &Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    let claude = bin.join(name);
    if !claude.exists() {
        std::os::unix::fs::symlink(fake_harness(), &claude).expect("symlink claude");
    }
    let wrapper = dir.join(format!("{name}-chat"));
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexport FAKE_HARNESS_MODE=chat\nexport FAKE_HARNESS_HOLD='{}'\n[ -f '{}' ] && . '{}'\nexec '{}' \"$@\"\n",
            hold.display(),
            dir.join("harness-env").display(),
            dir.join("harness-env").display(),
            claude.display()
        ),
    )
    .expect("write wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("chmod wrapper");
    wrapper
}

struct Spine {
    base_url: String,
    hub: Hub,
    db: testdb::TestDb,
    pool: PgPool,
    blobs: Arc<blob::Store>,
    runs: Arc<vesper_runner::runs::Service>,
    node_leases: Arc<vesper_realtime::node_lease::NodeLeaseCoordinator>,
    node_jobs: Arc<vesper_realtime::node_jobs::NodeJobDispatcher>,
    workspace_id: Uuid,
    user_id: Uuid,
    data_dir: PathBuf,
    hold: PathBuf,
    workers: AppWorkers,
    node: Option<LoopbackNodeLinkHandle>,
    extra_node_cancels: Mutex<Vec<CancellationToken>>,
    server: tokio::task::JoinHandle<()>,
    bg_cancel: CancellationToken,
    _dir: tempfile::TempDir,
}

impl Spine {
    /// Starts the router, the workers and the loopback node; `None` when no
    /// test database is configured outside CI.
    async fn start() -> Option<Self> {
        Self::start_with_executor(None).await
    }

    async fn start_with_executor(custom_executor: Option<Arc<dyn TurnExecutor>>) -> Option<Self> {
        Self::start_with(custom_executor, None).await
    }

    /// [`Spine::start`] with an executor and a Gemini stand-in for workflow
    /// image steps.
    async fn start_with(
        custom_executor: Option<Arc<dyn TurnExecutor>>,
        workflow_media: Option<Arc<dyn vesper_runner::engine::chat_images::ImageMedia>>,
    ) -> Option<Self> {
        Self::configured(custom_executor, workflow_media, false).await
    }

    async fn configured(
        custom_executor: Option<Arc<dyn TurnExecutor>>,
        workflow_media: Option<Arc<dyn vesper_runner::engine::chat_images::ImageMedia>>,
        instant: bool,
    ) -> Option<Self> {
        Self::configured_inner(custom_executor, workflow_media, instant, true, instant).await
    }

    /// Starts the control plane (router + `AppWorkers`) with no pre-enrolled
    /// runner nodes so multi-node tests can enroll and manage their own fleet.
    async fn start_mesh(instant: bool) -> Option<Self> {
        Self::configured_inner(None, None, instant, false, true).await
    }

    async fn configured_inner(
        custom_executor: Option<Arc<dyn TurnExecutor>>,
        workflow_media: Option<Arc<dyn vesper_runner::engine::chat_images::ImageMedia>>,
        instant: bool,
        spawn_default_node: bool,
        anonymous_api: bool,
    ) -> Option<Self> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return None,
            Err(err) => panic!("create test database: {err}"),
        };
        let pool = db.pool.clone();
        vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), hash_password)
            .await
            .expect("seed database");
        let me = vesper_db::identity::get_local_user(&pool)
            .await
            .expect("query local user")
            .expect("seeded local user");

        let dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::new(&BlobConfig {
            dir: dir.path().join("blobs"),
            buckets: vec!["artifacts".into(), "run-logs".into()],
            artifact_bucket: "artifacts".into(),
        }));
        blobs.ensure_buckets().await.expect("ensure buckets");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("local addr"));
        let mut state = AppState::with_runs(
            pool.clone(),
            Hub::new(),
            Arc::clone(&blobs),
            "0.2.0-test",
            // Starting a chat must not look for harness CLIs on the host:
            // codex chats would fail as "unavailable" without one.
            |runs| {
                // A Gemini-engine workflow image step validates as connected;
                // the control plane then draws it with no key configured.
                runs.workflow_seams = Some(vesper_runner::runs::workflow::WorkflowSeams {
                    gemini_image_status: Some(Arc::new(|_ws| {
                        Box::pin(async { ("gem-img".to_owned(), true, String::new()) })
                    })),
                    ..Default::default()
                });
                runs.model_discovery = Some(Arc::new(|harness, _key| {
                    Box::pin(async move {
                        Ok(vec![vesper_runner::chatmodels::Model {
                            id: format!("{harness}-test"),
                            label: format!("{harness} test"),
                            default: true,
                            ..Default::default()
                        }])
                    })
                }));
            },
        )
        .with_urls(base_url.as_str(), base_url.as_str());
        // The disposable loopback router accepts GPUI/admin requests when asked.
        state.anonymous_api = anonymous_api;
        let hub = state.hub.clone();
        let runs = Arc::clone(&state.runs);
        let node_leases = Arc::clone(&state.node_leases);
        let node_jobs = Arc::clone(&state.node_jobs);
        let resolver = state.nixpkgs_resolver.clone();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router(state)).await;
        });

        let bg_cancel = CancellationToken::new();
        let mut workers = AppWorkers::start(WorkerDeps {
            pool: pool.clone(),
            blobs: Arc::clone(&blobs),
            artifact_bucket: "artifacts".into(),
            data_dir: dir.path().join("app-data"),
            secret_box: None,
            runs: Arc::clone(&runs),
            pr_sync_interval_secs: 0,
            memory_consolidate_interval_secs: 0,
            cancel: bg_cancel.clone(),
        })
        .await;
        if let Some(media) = workflow_media {
            workers = workers.with_workflow_image_media(media);
        }
        let workers = workers
            .with_node_leases_and_instant(Arc::clone(&node_leases), base_url.clone(), instant)
            .with_node_jobs(Arc::clone(&node_jobs), Arc::clone(&node_leases), resolver);

        let hold = dir.path().join("release-held-turn");
        let data_dir = dir.path().join("loopback-node");
        let node = if spawn_default_node {
            let exec_cfg = ProcessTurnExecutorConfig::from_env(&data_dir)
                .with_sandbox_mode(NodeSandboxMode::Process)
                .with_binary_override("claude", harness_wrapper(dir.path(), &hold, "claude"))
                .with_binary_override("codex", harness_wrapper(dir.path(), &hold, "codex"))
                .with_binary_override("agy", harness_wrapper(dir.path(), &hold, "agy"));
            let token = provision_local_loopback_node(&pool, "fake", 2, "0.2.0-test")
                .await
                .expect("provision loopback node");
            let blob_client = Arc::new(
                vesper_node::NodeCasBlobClient::new(vesper_node::NodeCasBlobConfig::new(
                    &data_dir, &base_url, &token,
                ))
                .expect("blob client"),
            );
            let executor: Arc<dyn TurnExecutor> = custom_executor
                .unwrap_or_else(|| Arc::new(ProcessTurnExecutor::new(exec_cfg, Some(blob_client))));
            let handle = spawn_loopback_node_link_with_executor(
                &base_url,
                &token,
                LOOPBACK_APP_NODE_ID,
                2,
                executor,
            )
            .await
            .expect("spawn loopback node");
            tokio::time::timeout(Duration::from_secs(5), async {
                while node_leases.connected_node(LOOPBACK_APP_NODE_ID).is_none() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("loopback node connects");
            Some(handle)
        } else {
            None
        };

        Some(Self {
            base_url,
            hub,
            db,
            pool,
            blobs,
            runs,
            node_leases,
            node_jobs,
            workspace_id: me.workspace_id,
            user_id: me.id,
            data_dir,
            hold,
            workers,
            node,
            extra_node_cancels: Mutex::new(Vec::new()),
            server,
            bg_cancel,
            _dir: dir,
        })
    }

    async fn stop(self) {
        if let Some(node) = self.node {
            let _ = node.shutdown().await;
        }
        for cancel in self
            .extra_node_cancels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
        {
            cancel.cancel();
        }
        self.bg_cancel.cancel();
        self.workers.stop().await;
        self.server.abort();
        self.db.close().await;
    }

    async fn new_chat(&self, title: &str) -> Uuid {
        self.runs
            .start_chat(
                self.workspace_id,
                self.user_id,
                ChatInput {
                    title: title.into(),
                    ..ChatInput::default()
                },
            )
            .await
            .expect("start chat")
            .id
    }

    /// A chat filed in a new Space: only chats in a Space work in
    /// repositories (a chat outside one gets no checkout).
    async fn new_space_chat(&self, title: &str) -> Uuid {
        let space: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(self.workspace_id)
        .bind(self.user_id)
        .bind(format!("{title} space"))
        .fetch_one(&self.pool)
        .await
        .expect("create space");
        self.runs
            .start_chat(
                self.workspace_id,
                self.user_id,
                ChatInput {
                    title: title.into(),
                    space_id: Some(space),
                    ..ChatInput::default()
                },
            )
            .await
            .expect("start space chat")
            .id
    }

    async fn post(&self, chat_id: Uuid, body: &str) {
        let mut msg = ChatMessageInput::default();
        msg.body = body.into();
        msg.delivery_id = Some(Uuid::new_v4());
        let original = self
            .runs
            .post_chat_message(self.workspace_id, self.user_id, chat_id, msg.clone())
            .await
            .expect("post chat message");
        let replay = self
            .runs
            .post_chat_message(self.workspace_id, self.user_id, chat_id, msg)
            .await
            .expect("recover lost acknowledgement");
        assert_eq!(
            original.id, replay.id,
            "the same delivery must never start another turn"
        );
    }

    async fn run_id(&self, chat_id: Uuid) -> Uuid {
        sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT current_run_id FROM chat_sessions WHERE id = $1",
        )
        .bind(chat_id)
        .fetch_one(&self.pool)
        .await
        .expect("chat row")
        .expect("chat has a run")
    }

    /// Waits until the run's turn `seq` settles and returns it.
    async fn settled_turn(&self, run_id: Uuid, seq: i32) -> Turn {
        tokio::time::timeout(TURN_TIMEOUT, async {
            loop {
                let turn: Option<Turn> = sqlx::query_as(
                    "SELECT id, status, exit_code, started_at, process_started_at, ended_at \
                     FROM run_turns WHERE run_id = $1 AND seq = $2",
                )
                .bind(run_id)
                .bind(seq)
                .fetch_optional(&self.pool)
                .await
                .expect("query turn");
                if let Some(t) = turn
                    && t.status == "done"
                {
                    return t;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("turn {seq} of run {run_id} did not settle in {TURN_TIMEOUT:?}"))
    }

    /// The assistant reply recorded for a turn.
    async fn reply(&self, turn_id: Uuid) -> String {
        tokio::time::timeout(TURN_TIMEOUT, async {
            loop {
                let body: Option<String> = sqlx::query_scalar(
                    "SELECT body_md FROM chat_messages \
                     WHERE run_turn_id = $1 AND role = 'assistant' ORDER BY seq DESC LIMIT 1",
                )
                .bind(turn_id)
                .fetch_optional(&self.pool)
                .await
                .expect("query reply");
                if let Some(b) = body {
                    return b;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no reply for turn {turn_id}"))
    }

    /// `GET path` on the API as the signed-in person (a browser session).
    async fn api_get(&self, path: &str) -> serde_json::Value {
        let session = vesper_http::session::new_session(&self.pool)
            .await
            .expect("browser session");
        reqwest::Client::new()
            .get(format!("{}{path}", self.base_url))
            .header(reqwest::header::COOKIE, format!("vesper_session={session}"))
            .send()
            .await
            .expect("request")
            .error_for_status()
            .expect("status")
            .json()
            .await
            .expect("json")
    }

    /// Connects a connector `slug` and lets the chat's persona use it, as
    /// the person does in Settings.
    async fn grant_connector(&self, chat_id: Uuid, slug: &str) {
        let granted = sqlx::query(
            "WITH c AS ( \
                 INSERT INTO connectors (workspace_id, user_id, name, slug, url, auth_kind, status) \
                 VALUES ($1, $2, $3, $3, 'https://mcp.example.com/mcp', 'none', 'connected') \
                 RETURNING id) \
             INSERT INTO connector_personas (connector_id, persona_id) \
             SELECT c.id, COALESCE(s.speaker_persona_id, s.persona_id) \
             FROM c, chat_sessions s \
             WHERE s.id = $4 AND COALESCE(s.speaker_persona_id, s.persona_id) IS NOT NULL",
        )
        .bind(self.workspace_id)
        .bind(self.user_id)
        .bind(slug)
        .bind(chat_id)
        .execute(&self.pool)
        .await
        .expect("grant connector");
        assert_eq!(granted.rows_affected(), 1, "the chat has no persona");
    }

    /// Saves an entry in the person's own memory.
    async fn remember(&self, title: &str) {
        vesper_knowledge::memory::Service::new(self.pool.clone())
            .save(
                &vesper_knowledge::memory::Owner {
                    workspace_id: self.workspace_id,
                    user_id: self.user_id,
                    ..Default::default()
                },
                vesper_knowledge::memory::Input {
                    title: title.into(),
                    summary: "spine memory".into(),
                    body: "spine memory body".into(),
                    r#type: "preference".into(),
                    ..Default::default()
                },
                &vesper_knowledge::memory::Source {
                    label: "manual".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("save memory");
    }

    /// Adds a workspace-wide learned skill, as approving a proposal does.
    async fn approve_skill(&self, name: &str) {
        sqlx::query(
            "INSERT INTO active_skills (workspace_id, scope, target_id, name, description, body) \
             VALUES ($1, 'workspace', '', $2, 'Spine playbook', 'Do the spine thing.')",
        )
        .bind(self.workspace_id)
        .bind(name)
        .execute(&self.pool)
        .await
        .expect("approve skill");
    }

    fn workspace(&self, run_id: Uuid) -> PathBuf {
        self.data_dir.join("workspaces").join(run_id.to_string())
    }

    /// Waits until the run's turn `seq` reaches any terminal status (`done`,
    /// `failed`, or `cancelled`) so failing-turn assertions don't wait for
    /// `TURN_TIMEOUT`.
    async fn terminal_turn(&self, run_id: Uuid, seq: i32) -> Turn {
        tokio::time::timeout(TURN_TIMEOUT, async {
            loop {
                let turn: Option<Turn> = sqlx::query_as(
                    "SELECT id, status, exit_code, started_at, process_started_at, ended_at \
                     FROM run_turns WHERE run_id = $1 AND seq = $2",
                )
                .bind(run_id)
                .bind(seq)
                .fetch_optional(&self.pool)
                .await
                .expect("query turn");
                if let Some(t) = turn
                    && matches!(t.status.as_str(), "done" | "failed" | "cancelled")
                {
                    return t;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!("turn {seq} of run {run_id} did not terminate in {TURN_TIMEOUT:?}")
        })
    }

    /// Enrolls (or re-connects with an existing token) and attaches an
    /// independent in-process [`vesper_node::NodeLinkClient`] with its own
    /// `data_dir`, per-node hold file, CAS blob cache, and local CLI session
    /// directory.
    async fn spawn_node(&self, spec: SpineNodeSpec) -> SpineNode {
        let data_dir = self._dir.path().join("nodes").join(&spec.node_id);
        std::fs::create_dir_all(&data_dir).expect("create node data_dir");
        let hold = data_dir.join("release-held-turn");
        let sessions_dir = data_dir.join("sessions");
        std::fs::create_dir_all(&sessions_dir).expect("create node sessions_dir");

        if !data_dir.join("harness-env").exists() {
            std::fs::write(
                data_dir.join("harness-env"),
                format!(
                    "export FAKE_HARNESS_SESSION_DIR='{}'\n{}",
                    sessions_dir.display(),
                    spec.extra_harness_env
                ),
            )
            .expect("write node harness-env");
        }

        let (backends, capabilities) = spec.profile();
        let node_token = if let Some(existing) = spec.existing_token.clone() {
            existing
        } else {
            let minted = vesper_db::runner_nodes::mint_enrollment_token(
                &self.pool,
                &vesper_db::runner_nodes::MintEnrollmentTokenParams {
                    workspace_id: self.workspace_id,
                    created_by_user_id: Some(self.user_id),
                    label: format!("spine-{}", spec.node_id),
                    ttl: Some(Duration::from_secs(300)),
                },
            )
            .await
            .expect("mint enrollment token");
            let redeemed = vesper_db::runner_nodes::redeem_enrollment_token(
                &self.pool,
                &minted.plaintext_token,
                &vesper_db::runner_nodes::RedeemEnrollmentParams {
                    node_id: spec.node_id.clone(),
                    name: spec.name.clone(),
                    hostname: format!("{}.spine.local", spec.node_id),
                    os: spec.os.clone(),
                    arch: spec.arch.clone(),
                    backends: backends.clone(),
                    capabilities: capabilities.clone(),
                    slot_limit: i32::try_from(spec.slot_limit.max(1)).unwrap_or(4),
                    power_state: spec.power_state.as_str().to_owned(),
                    ac_only: spec.ac_only,
                    tailscale_addrs: Vec::new(),
                    disk_stats: serde_json::to_value(&spec.disk_stats).expect("disk_stats json"),
                    sandbox_kind: "unknown".into(),
                    resource_stats: serde_json::json!({}),
                    version: "0.2.0-test".into(),
                },
            )
            .await
            .expect("redeem enrollment token");
            redeemed.node_token
        };

        let blob_client = Arc::new(
            vesper_node::NodeCasBlobClient::new(vesper_node::NodeCasBlobConfig::new(
                &data_dir,
                &self.base_url,
                &node_token,
            ))
            .expect("node blob client"),
        );

        let mut exec_cfg = ProcessTurnExecutorConfig::from_env(&data_dir)
            .with_sandbox_mode(NodeSandboxMode::Process);
        exec_cfg.binary_overrides.clear();
        let wrapper_bin = data_dir.join("wrapper-bin");
        let node_home = data_dir.join("home");
        std::fs::create_dir_all(&wrapper_bin).expect("create wrapper_bin");
        std::fs::create_dir_all(&node_home).expect("create node_home");
        for cli in &spec.harnesses {
            let wrapper = harness_wrapper(&data_dir, &hold, cli);
            let on_path = wrapper_bin.join(cli);
            if !on_path.exists() {
                std::os::unix::fs::symlink(&wrapper, &on_path).expect("symlink wrapper_bin");
            }
            exec_cfg = exec_cfg.with_binary_override(cli.as_str(), wrapper);
        }
        let inherited_path = std::env::var("PATH").unwrap_or_default();
        exec_cfg = exec_cfg.with_extra_env(BTreeMap::from([
            ("HOME".to_owned(), node_home.to_string_lossy().into_owned()),
            (
                "PATH".to_owned(),
                format!("{}:{inherited_path}", wrapper_bin.display()),
            ),
        ]));
        let git_ssh = data_dir.join("loopback-git-ssh.sh");
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::write(
                &git_ssh,
                "#!/bin/sh\nwhile [ \"$#\" -gt 1 ]; do shift; done\nexec sh -c \"$1\"\n",
            )
            .expect("write loopback-git-ssh.sh");
            std::fs::set_permissions(&git_ssh, std::fs::Permissions::from_mode(0o755))
                .expect("chmod loopback-git-ssh.sh");
        }
        let mut job_registry = vesper_node::NodeJobRegistry::new();
        job_registry.register(
            vesper_node_proto::NodeJobKind::ReadWorkspaceFile,
            Arc::new(vesper_node::ProcessReadWorkspaceFileHandler::new(
                data_dir.join("workspaces"),
            )),
        );
        let executor: Arc<dyn TurnExecutor> = match spec.custom_executor {
            Some(custom) => custom,
            None => {
                let proc_exec = Arc::new(ProcessTurnExecutor::new(exec_cfg, Some(blob_client)));
                job_registry.register(
                    vesper_node_proto::NodeJobKind::WorkspaceCleanup,
                    Arc::new(vesper_node::ProcessWorkspaceCleanupHandler::new(
                        Arc::clone(&proc_exec),
                    )),
                );
                // As `vesper serve`'s loopback node and `vesper runner connect`.
                job_registry.register(
                    vesper_node_proto::NodeJobKind::WorkspaceRelease,
                    Arc::new(vesper_node::ProcessWorkspaceReleaseHandler::new(
                        Arc::clone(&proc_exec),
                    )),
                );
                job_registry.register(
                    vesper_node_proto::NodeJobKind::StoragePrune,
                    Arc::new(vesper_node::ProcessStoragePruneHandler::new(Arc::clone(
                        &proc_exec,
                    ))),
                );
                Arc::new(LoopbackGitTurnExecutor {
                    inner: proc_exec as Arc<dyn TurnExecutor>,
                    git_ssh,
                })
            }
        };

        let mut link_cfg =
            vesper_node::NodeLinkConfig::new(&self.base_url, &node_token, &spec.node_id)
                .with_slot_limit(spec.slot_limit.max(1))
                .with_reconnect_delay(Duration::from_millis(40), Duration::from_millis(250));
        link_cfg.name = spec.name;
        link_cfg.hostname = format!("{}.spine.local", spec.node_id);
        link_cfg.os = spec.os;
        link_cfg.arch = spec.arch;
        link_cfg.backends = backends;
        link_cfg.capabilities = capabilities;
        link_cfg.power_state = spec.power_state;
        link_cfg.ac_only = spec.ac_only;
        link_cfg.disk_stats = spec.disk_stats;
        link_cfg.isolation = spec.isolation;

        let client = vesper_node::NodeLinkClient::new(link_cfg, executor)
            .expect("build NodeLinkClient")
            .with_job_registry(job_registry);
        let cancel = CancellationToken::new();
        self.extra_node_cancels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(cancel.clone());
        let task_cancel = cancel.clone();
        let join = tokio::spawn(async move { client.run_until_shutdown(task_cancel).await });

        let expected_id = spec.node_id.clone();
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.node_leases.connected_node(&expected_id).is_none() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("node {expected_id} failed to connect over Node Link"));

        SpineNode {
            node_id: spec.node_id,
            node_token,
            data_dir,
            hold,
            sessions_dir,
            cancel,
            join,
        }
    }
}

struct LoopbackGitTurnExecutor {
    inner: Arc<dyn TurnExecutor>,
    git_ssh: PathBuf,
}

impl TurnExecutor for LoopbackGitTurnExecutor {
    fn workspace_host_path(&self, run_id: &str) -> Option<String> {
        self.inner.workspace_host_path(run_id)
    }

    fn clear_idle_sessions(&self) {
        self.inner.clear_idle_sessions();
    }

    fn supports_tool_classifier(&self) -> bool {
        self.inner.supports_tool_classifier()
    }

    fn plan_write_guard_isolations(&self) -> Vec<&'static str> {
        self.inner.plan_write_guard_isolations()
    }

    fn classify_tool<'a>(
        &'a self,
        req: vesper_node_proto::ClassifyToolRequest,
        cancel: CancellationToken,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = vesper_node_proto::ClassifyToolResult> + Send + 'a>,
    > {
        self.inner.classify_tool(req, cancel)
    }

    fn prepare_chat<'a>(
        &'a self,
        ctx: TurnExecutionContext,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<TurnSettlement, NodeError>> + Send + 'a>,
    > {
        self.inner.prepare_chat(ctx)
    }

    fn execute_turn<'a>(
        &'a self,
        mut ctx: TurnExecutionContext,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<TurnSettlement, NodeError>> + Send + 'a>,
    > {
        if ctx
            .spec
            .repo_checkouts
            .iter()
            .any(|r| r.clone_url.starts_with("ssh://127.0.0.1/"))
        {
            ctx.spec
                .credentials
                .env
                .entry("GIT_SSH_COMMAND".to_owned())
                .or_insert_with(|| self.git_ssh.to_string_lossy().into_owned());
        }
        self.inner.execute_turn(ctx)
    }

    fn execute_turn_job<'a>(
        &'a self,
        mut req: vesper_node_proto::TurnJobRequest,
        cancel: CancellationToken,
        event_tx: tokio::sync::mpsc::UnboundedSender<vesper_node_proto::RunnerTurnEvent>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = vesper_node_proto::TurnJobResult> + Send + 'a>,
    > {
        if req.kind == vesper_node_proto::TurnJobKind::PushStage
            && req
                .payload
                .get("repo_url")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|u| u.starts_with("ssh://127.0.0.1/"))
            && let Some(obj) = req.payload.as_object_mut()
        {
            let env = obj.entry("env").or_insert_with(|| serde_json::json!({}));
            if let Some(env_obj) = env.as_object_mut() {
                env_obj
                    .entry("GIT_SSH_COMMAND".to_owned())
                    .or_insert_with(|| serde_json::json!(self.git_ssh.to_string_lossy()));
            }
        }
        self.inner.execute_turn_job(req, cancel, event_tx)
    }
}

struct SpineNodeSpec {
    node_id: String,
    name: String,
    slot_limit: u32,
    isolation: String,
    driver: String,
    os: String,
    arch: String,
    capabilities: Vec<String>,
    harnesses: Vec<String>,
    ac_only: bool,
    power_state: vesper_node_proto::NodePowerState,
    disk_stats: vesper_node_proto::NodeDiskStats,
    extra_harness_env: String,
    existing_token: Option<String>,
    custom_executor: Option<Arc<dyn TurnExecutor>>,
}

impl SpineNodeSpec {
    fn microvm(node_id: impl Into<String>, slot_limit: u32) -> Self {
        let id = node_id.into();
        Self {
            name: id.clone(),
            node_id: id,
            slot_limit,
            isolation: vesper_node_proto::ISOLATION_MICROVM.to_owned(),
            driver: "fake".to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            capabilities: Vec::new(),
            harnesses: vec!["claude".into(), "codex".into(), "agy".into()],
            ac_only: false,
            power_state: vesper_node_proto::NodePowerState::Ac,
            disk_stats: vesper_node_proto::NodeDiskStats {
                available_bytes: 50 << 30,
                total_bytes: 100 << 30,
                ..Default::default()
            },
            extra_harness_env: String::new(),
            existing_token: None,
            custom_executor: None,
        }
    }

    fn host(node_id: impl Into<String>, slot_limit: u32) -> Self {
        let mut spec = Self::microvm(node_id, slot_limit);
        spec.isolation = vesper_node_proto::ISOLATION_HOST.to_owned();
        spec.driver = "host".to_owned();
        spec
    }

    fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn with_platform(mut self, os: impl Into<String>, arch: impl Into<String>) -> Self {
        self.os = os.into();
        self.arch = arch.into();
        self
    }

    fn with_capabilities<I, S>(mut self, caps: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.capabilities.extend(caps.into_iter().map(Into::into));
        self
    }

    fn with_harnesses<I, S>(mut self, clis: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.harnesses = clis.into_iter().map(Into::into).collect();
        self
    }

    fn with_existing_token(mut self, token: impl Into<String>) -> Self {
        self.existing_token = Some(token.into());
        self
    }

    fn profile(&self) -> (Vec<String>, Vec<String>) {
        let mut backends = vesper_node::default_node_backends();
        if !backends
            .iter()
            .any(|b| b.eq_ignore_ascii_case(&self.driver))
        {
            backends.push(self.driver.clone());
        }
        let mut capabilities = vec![
            self.driver.clone(),
            format!("backend:{}", self.driver),
            "job:read_workspace_file".to_owned(),
        ];
        for cli in &self.harnesses {
            let canonical = match cli.as_str() {
                "claude" => "claude-code",
                "codex" => "codex",
                "agy" => "antigravity",
                other => other,
            };
            capabilities.push(format!("harness:{canonical}"));
        }
        for cap in &self.capabilities {
            if !capabilities.iter().any(|c| c == cap) {
                capabilities.push(cap.clone());
            }
        }
        (backends, capabilities)
    }
}

struct SpineNode {
    node_id: String,
    node_token: String,
    data_dir: PathBuf,
    hold: PathBuf,
    sessions_dir: PathBuf,
    cancel: CancellationToken,
    join: tokio::task::JoinHandle<Result<(), NodeError>>,
}

impl SpineNode {
    fn workspace(&self, run_id: Uuid) -> PathBuf {
        self.data_dir.join("workspaces").join(run_id.to_string())
    }

    fn started_marker(&self) -> PathBuf {
        PathBuf::from(format!("{}.started", self.hold.display()))
    }

    fn reset_hold(&self) {
        let _ = std::fs::remove_file(&self.hold);
        let _ = std::fs::remove_file(self.started_marker());
    }

    async fn wait_holding(&self) {
        let started = self.started_marker();
        tokio::time::timeout(TURN_TIMEOUT, async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("node {} did not reach held state", self.node_id));
    }

    fn release_hold(&self) {
        std::fs::write(&self.hold, b"").expect("release node hold");
    }

    async fn disconnect(self, spine: &Spine) -> String {
        let id = self.node_id.clone();
        let tok = self.node_token.clone();
        self.cancel.cancel();
        let _ = self.join.await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while spine.node_leases.connected_node(&id).is_some() {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("node {id} stayed registered after disconnect"));
        tok
    }
}

#[derive(Debug, sqlx::FromRow)]
struct Turn {
    id: Uuid,
    status: String,
    exit_code: Option<i32>,
    started_at: chrono::DateTime<chrono::Utc>,
    process_started_at: Option<chrono::DateTime<chrono::Utc>>,
    ended_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_loopback_node_link_turns() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    let began = Instant::now();
    let chat = spine.new_chat("Golden Spine").await;
    spine.grant_connector(chat, "spine-gamedev").await;
    spine.remember("Prefers tabs over spaces").await;
    spine.approve_skill("spine-playbook").await;

    // Turn 1: the agent makes its workspace a git repository, as a chat with
    // a checkout has, so the worktree checks below are real. It also prints
    // the connector entry of its harness MCP config: the persona's connector
    // must survive the turn compiler and the node's executor.
    spine
        .post(
            chat,
            "sh: git init -q && git -c user.email=spine@example.com -c user.name=Spine commit -q --allow-empty -m init && echo repo-ready && grep -o 'connectors/[a-z-]*' .vesper-run/mcp.json",
        )
        .await;
    let run_id = spine.run_id(chat).await;
    let t1 = spine.settled_turn(run_id, 1).await;
    assert_eq!(t1.exit_code, Some(0), "turn 1: {t1:?}");
    let r1 = spine.reply(t1.id).await;
    assert!(r1.contains("repo-ready"), "turn 1 reply: {r1}");
    assert!(
        r1.contains("connectors/spine-gamedev"),
        "the persona's connector never reached the harness MCP config: {r1}"
    );

    // Turn 2, sent the moment turn 1 settled: claimed at once (the finished
    // turn's lease must not hold it back), and the turn's own env is set.
    spine
        .post(
            chat,
            "sh: printf 'token=%s names=' \"$VESPER_TOKEN\"; env | grep '^VESPER_' | cut -d= -f1 | sort | tr '\\n' ' '",
        )
        .await;
    let t2 = spine.settled_turn(run_id, 2).await;
    let claimed = t2.process_started_at.expect("turn 2 was claimed");
    let wait = (claimed - t2.started_at).to_std().unwrap_or_default();
    assert!(
        wait < MAX_FOLLOW_UP_CLAIM,
        "follow-up turn waited {wait:?} to be claimed (turn 1 ended {:?}, turn 2 queued {}, claimed {claimed})",
        t1.ended_at,
        t2.started_at
    );
    let r2 = spine.reply(t2.id).await;
    for name in [
        "VESPER_RUN_ID",
        "VESPER_TURN_ID",
        "VESPER_MCP_URL",
        "VESPER_TOKEN",
    ] {
        assert!(r2.contains(name), "turn 2 env lacks {name}: {r2}");
    }
    assert!(
        !r2.contains("VESPER_SUBAGENT_JOB_ID"),
        "a main turn is not a subagent: {r2}"
    );
    // The agent printed its MCP token; the shared output pump redacts it
    // before it is streamed, stored or uploaded.
    assert!(
        r2.contains("token=[redacted]") && !r2.contains("token=vsp_"),
        "the turn token reached the reply: {r2}"
    );

    // The workspace the turns ran in passes the clean_worktree gate even
    // though every turn writes `.agents/rules/vesper-01.md` and `.vesper-run/`.
    let ws = spine.workspace(run_id);
    let expected_ws = std::fs::canonicalize(&ws)
        .unwrap_or_else(|_| ws.clone())
        .to_string_lossy()
        .into_owned();
    let recorded_paths =
        vesper_runner::store::runner::run_workspace_host_paths(&spine.pool, &[run_id])
            .await
            .expect("query run workspace host path");
    assert_eq!(
        recorded_paths.len(),
        1,
        "Node Link LeaseAccept must record workspace_host_path even with workspace_volume NULL"
    );
    assert_eq!(recorded_paths[0].path, expected_ws);
    assert!(
        ws.join(".agents/rules/vesper-01.md").is_file(),
        "turns write the generated rule file into {}",
        ws.display()
    );
    // The chat's instructions are the full chat section, not a thin one:
    // the person's memory index, the assistant's playbooks and the learned
    // skill all reach the turn.
    let section =
        std::fs::read_to_string(ws.join(".vesper-run/agents-section.md")).expect("agents section");
    assert!(
        section.contains("### Memory index") && section.contains("Prefers tabs over spaces"),
        "the memory index never reached the chat's instructions"
    );
    let learned = ws.join(".claude/skills/spine-playbook/SKILL.md");
    assert!(
        std::fs::read_to_string(&learned).is_ok_and(|b| b.contains("Do the spine thing.")),
        "the learned skill never reached {}",
        learned.display()
    );
    let (clean, _, detail) = vesper_node::git::check_git_clean_worktree(
        &ws,
        &BTreeMap::new(),
        &CancellationToken::new(),
    )
    .await
    .expect("clean_worktree check");
    assert!(clean, "generated files dirty the worktree: {detail}");

    // Every turn's transcript reached the blob store, without the turn token.
    for seq in [1, 2] {
        let key = vesper_node::transcript_key(&run_id.to_string(), "", seq);
        let obj = spine
            .blobs
            .get("run-logs", &key)
            .await
            .unwrap_or_else(|err| panic!("transcript {key}: {err}"));
        assert!(obj.content_length > 0, "transcript {key} is empty");
    }

    // A push requested as turn 2's last step reaches the dispatcher only
    // after turn 2 settled: the run's node still stages it rather than
    // leaving it in `staging` for good. The checkout has no origin, so the
    // node's push refuses, which proves the job ran there.
    let push_id: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests \
             (workspace_id, user_id, chat_id, run_id, turn_id, agent_id, repo_url, branch, title) \
         SELECT r.workspace_id, $2, $3, r.id, $4, r.agent_id, \
                'https://github.com/example/spine.git', 'HEAD', 'Spine push' \
         FROM runs r WHERE r.id = $1 \
         RETURNING id",
    )
    .bind(run_id)
    .bind(spine.user_id)
    .bind(chat)
    .bind(t2.id)
    .fetch_one(&spine.pool)
    .await
    .expect("insert push request");
    let (state, staging_ref, error): (String, Option<String>, Option<String>) =
        tokio::time::timeout(TURN_TIMEOUT, async {
            loop {
                let row: (String, Option<String>, Option<String>) = sqlx::query_as(
                    "SELECT state, staging_ref, error FROM push_requests WHERE id = $1",
                )
                .bind(push_id)
                .fetch_one(&spine.pool)
                .await
                .expect("query push request");
                if row.0 != "staging" {
                    return row;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("a push requested at the end of a turn is staged after it settles");
    assert!(staging_ref.is_some(), "push was never claimed for staging");
    assert_eq!(state, "failed", "push staging: {error:?}");
    assert!(
        error.as_deref().is_some_and(|e| e.contains("origin")),
        "the node's push should refuse a checkout without origin: {error:?}"
    );

    // Turn 3 holds the run open while an isolated helper subagent runs.
    spine.post(chat, "held").await;
    let started = PathBuf::from(format!("{}.started", spine.hold.display()));
    tokio::time::timeout(TURN_TIMEOUT, async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("turn 3 starts holding");
    let job = create_subagent_job(
        &spine.pool,
        &CreateSubagentJobParams {
            run_id,
            agent_type: "helper".into(),
            role: "Spine Helper".into(),
            prompt: "sh: printf 'job=%s cwd=%s token=%s' \"$VESPER_SUBAGENT_JOB_ID\" \"$PWD\" \"${VESPER_TOKEN:-none}\"".into(),
            tier: "fast".into(),
            model: "claude-haiku-4-5".into(),
            effort: "low".into(),
            requested_tier: "fast".into(),
            reason: "golden spine".into(),
            batch_id: None,
            isolated: true,
        },
    )
    .await
    .expect("create subagent job")
    .expect("subagent job row");
    let (status, result, error): (String, String, String) =
        tokio::time::timeout(TURN_TIMEOUT, async {
            loop {
                let row: (String, String, String) = sqlx::query_as(
                    "SELECT status, result_text, error FROM subagent_jobs WHERE id = $1",
                )
                .bind(job.id)
                .fetch_one(&spine.pool)
                .await
                .expect("query job");
                if row.0 == "completed" || row.0 == "failed" || row.0 == "canceled" {
                    return row;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("subagent job settles");
    assert_eq!(status, "completed", "subagent failed: {error} / {result}");
    assert!(
        result.contains(&format!("job={}", job.id)),
        "helper lacks VESPER_SUBAGENT_JOB_ID: {result}"
    );
    assert!(
        result.contains("token=none"),
        "helper must not get the parent's MCP token: {result}"
    );
    let cwd = result
        .split("cwd=")
        .nth(1)
        .and_then(|s| s.split(' ').next())
        .unwrap_or_default();
    assert!(
        cwd.contains("subagent-worktrees") && Path::new(cwd) != ws,
        "isolated helper must run in its own worktree, ran in {cwd:?}: {result}"
    );

    // Feed canonical harness events while the turn is still open.
    for subagent in [false, true, true] {
        vesper_runner::store::runs::add_run_event(
            &spine.pool,
            run_id,
            "tool_call",
            &serde_json::json!({"tool":"Read","subagent":subagent}),
        )
        .await
        .unwrap();
    }
    std::fs::write(&spine.hold, b"").expect("release held turn");
    let t3 = spine.settled_turn(run_id, 3).await;
    assert_eq!(t3.exit_code, Some(0), "turn 3: {t3:?}");

    let (usage, reply_usage): (serde_json::Value, serde_json::Value) = sqlx::query_as(
        "SELECT t.usage, m.usage FROM run_turns t JOIN chat_messages m ON m.run_turn_id=t.id
         WHERE t.id=$1 AND m.role='assistant' AND m.usage IS NOT NULL",
    )
    .bind(t3.id)
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    for counts in [usage, reply_usage] {
        assert_eq!(counts["subagent_tool_calls"], 2);
        assert_eq!(counts["tool_calls"], 1);
    }
    let took = began.elapsed();
    eprintln!("golden spine: three turns and a subagent in {took:?}");
    spine.stop().await;
}

/// Captures each [`PreparedTurnSpec`] delivered over Node Link without
/// running a real git clone against an external host.
struct RecordingTurnExecutor {
    context_per_turn: i64,
    specs: Arc<Mutex<Vec<PreparedTurnSpec>>>,
}

impl TurnExecutor for RecordingTurnExecutor {
    fn execute_turn(
        &self,
        ctx: TurnExecutionContext,
    ) -> BoxFuture<'static, Result<TurnSettlement, NodeError>> {
        let specs = Arc::clone(&self.specs);
        let context_per_turn = self.context_per_turn;
        Box::pin(async move {
            let seq = ctx.spec.seq;
            specs.lock().expect("lock specs").push(ctx.spec);
            Ok(TurnSettlement {
                final_text: format!("recorded turn {seq}"),
                usage: vesper_node_proto::RunnerTurnUsage {
                    context_tokens: i64::from(seq) * context_per_turn,
                    ..Default::default()
                },
                exit_code: Some(0),
                ..TurnSettlement::default()
            })
        })
    }
}

/// A fresh chat run resuming after an idle cleanup (with a saved
/// `chat_repositories.checkpoint_branch` and `assigned_node_id IS NULL`)
/// must arrive on Node Link with `hydrate_from_checkpoint = true` on its
/// initial placement, then suppress hydration on warm follow-up turns on
/// the same node so live local edits are never overwritten.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_hydrates_saved_chat_checkpoint_on_initial_turn_only() {
    let specs = Arc::new(Mutex::new(Vec::<PreparedTurnSpec>::new()));
    let executor: Arc<dyn TurnExecutor> = Arc::new(RecordingTurnExecutor {
        specs: Arc::clone(&specs),
        context_per_turn: 123,
    });
    let Some(spine) = Spine::start_with_executor(Some(executor)).await else {
        return;
    };

    let chat = spine.new_space_chat("Checkpoint Hydration").await;
    let saved_ref = "refs/vesper/checkpoints/chat/deadbeef/01900000-0000-7000-8000-000000000001";
    sqlx::query(
        "INSERT INTO chat_repositories (chat_id, repo_url, directory, checkpoint_branch) \
         VALUES ($1, 'https://github.com/example/vesper-test.git', '.', $2)",
    )
    .bind(chat)
    .bind(saved_ref)
    .execute(&spine.pool)
    .await
    .expect("attach repo with saved checkpoint");

    // Turn 1: initial placement of a brand-new run (`assigned_node_id = NULL`).
    // Must hydrate from the saved chat checkpoint ref.
    spine.post(chat, "resume overnight work").await;
    let run_id = spine.run_id(chat).await;
    let t1 = spine.settled_turn(run_id, 1).await;
    assert_eq!(t1.exit_code, Some(0), "turn 1: {t1:?}");

    // Turn 2: warm sticky follow-up on the same node while
    // `chat_repositories.checkpoint_branch` is still populated.
    // Must NOT re-hydrate over the live local working tree.
    spine.post(chat, "keep going on warm checkout").await;
    let t2 = spine.settled_turn(run_id, 2).await;
    assert_eq!(t2.exit_code, Some(0), "turn 2: {t2:?}");

    let contexts: Vec<Option<i64>> = sqlx::query_scalar(
        "SELECT (usage->>'context_tokens')::bigint FROM run_turns WHERE run_id=$1 ORDER BY seq",
    )
    .bind(run_id)
    .fetch_all(&spine.pool)
    .await
    .unwrap();
    assert_eq!(
        contexts,
        [Some(123), Some(246)],
        "each reply keeps its own context size"
    );

    let recorded = specs.lock().expect("lock specs").clone();
    assert_eq!(recorded.len(), 2, "expected 2 recorded specs");

    let s1 = &recorded[0];
    assert!(
        s1.hydrate_from_checkpoint,
        "initial turn of a fresh run with a saved chat checkpoint must set hydrate_from_checkpoint=true; got chat_id={:?} cp={:?} repos={:?}",
        s1.chat_id, s1.checkpoint_branch, s1.repo_checkouts
    );
    assert_eq!(s1.checkpoint_branch.as_deref(), Some(saved_ref));
    assert_eq!(
        s1.repo_checkouts
            .first()
            .and_then(|r| r.checkpoint_branch.as_deref()),
        Some(saved_ref)
    );

    let s2 = &recorded[1];
    assert!(
        !s2.hydrate_from_checkpoint,
        "warm follow-up turn on the same node must not re-hydrate over live edits"
    );

    // A chat outside a Space never checks out its repository, even with one
    // attached and a saved checkpoint: code work happens in a Space.
    let quick = spine.new_chat("Quick Question").await;
    sqlx::query(
        "INSERT INTO chat_repositories (chat_id, repo_url, directory, checkpoint_branch) \
         VALUES ($1, 'https://github.com/example/vesper-test.git', '.', $2)",
    )
    .bind(quick)
    .bind(saved_ref)
    .execute(&spine.pool)
    .await
    .expect("attach repo to a chat outside a Space");
    spine.post(quick, "what's a good used car?").await;
    let quick_run = spine.run_id(quick).await;
    let q1 = spine.settled_turn(quick_run, 1).await;
    assert_eq!(q1.exit_code, Some(0), "quick turn: {q1:?}");
    let recorded = specs.lock().expect("lock specs").clone();
    let s3 = recorded.last().expect("quick turn spec");
    assert!(
        s3.repo_checkouts.is_empty() && !s3.hydrate_from_checkpoint,
        "a chat outside a Space got a checkout: {:?}",
        s3.repo_checkouts
    );

    spine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_reads_explicit_page_without_an_upload() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    let chat = spine.new_chat("Explicit context").await;
    let page: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, path, author_type, author_id, audience)
         VALUES ($1, 'note', 'Guide', 'Docs/Guide', 'user', $2, 'shared') RETURNING id",
    )
    .bind(spine.workspace_id)
    .bind(spine.user_id)
    .fetch_one(&spine.pool)
    .await
    .expect("create page");
    sqlx::query(
        "WITH version AS (
             INSERT INTO artifact_versions (artifact_id, seq, label, created_by_type, created_by_id, body_md)
             VALUES ($1, 1, 'v1', 'user', $2, 'explicit-page-marker') RETURNING id
         ) UPDATE artifacts SET current_version_id = (SELECT id FROM version) WHERE id = $1",
    )
    .bind(page)
    .bind(spine.user_id)
    .execute(&spine.pool)
    .await
    .expect("publish page");
    let mut msg = ChatMessageInput::default();
    msg.body = "sh: cat .vesper-run/context/chat-turn-1-ref-1.md".into();
    msg.context_refs
        .push(vesper_runner::runs::chat::ChatContextRef {
            kind: "page".into(),
            id: Some(page),
            ..Default::default()
        });
    spine
        .runs
        .post_chat_message(spine.workspace_id, spine.user_id, chat, msg)
        .await
        .expect("attach page");
    let run_id = spine.run_id(chat).await;
    let turn = spine.settled_turn(run_id, 1).await;
    let reply = spine.reply(turn.id).await;
    let reads: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM artifact_reads ar
         JOIN artifacts a ON a.current_version_id = ar.version_id
         JOIN runs r ON r.id = ar.run_id AND r.agent_id = ar.agent_id
         WHERE r.id = $1 AND a.id = $2 AND ar.read_at < $3",
    )
    .bind(run_id)
    .bind(page)
    .bind(turn.started_at)
    .fetch_one(&spine.pool)
    .await
    .expect("context reads");
    assert_eq!(reads, 1, "expected one pre-turn page read");
    let section = std::fs::read_to_string(
        spine
            .workspace(run_id)
            .join(".vesper-run/agents-section.md"),
    )
    .expect("read generated instructions");
    assert!(
        section.contains("## Context\n\n- `.vesper-run/context/chat-turn-1-ref-1.md`"),
        "missing context index"
    );
    spine.stop().await;
    assert!(
        reply.contains("explicit-page-marker"),
        "harness reply: {reply}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_extracts_zip_uploads() {
    use std::io::{Cursor, Write};
    let Some(spine) = Spine::start().await else {
        return;
    };
    let chat = spine.new_chat("ZIP upload").await;
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for name in ["docs/note.txt", "../escape.txt"] {
        archive
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(b"archive-marker").unwrap();
    }
    let bytes = archive.finish().unwrap().into_inner();
    spine
        .blobs
        .put(
            "artifacts",
            "uploads/demo.zip",
            &bytes[..],
            bytes.len() as u64,
            "application/zip",
        )
        .await
        .unwrap();
    let upload: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_attachments (workspace_id,user_id,filename,content_type,size_bytes,blob_key)
         VALUES ($1,$2,'demo.zip','application/zip',$3,'uploads/demo.zip') RETURNING id",
    ).bind(spine.workspace_id).bind(spine.user_id).bind(bytes.len() as i64)
    .fetch_one(&spine.pool).await.unwrap();
    let mut msg = ChatMessageInput::default();
    msg.body = "sh: cat .vesper-run/attachments/turn-1/1-demo/docs/note.txt".into();
    msg.attachment_ids.push(upload);
    spine
        .runs
        .post_chat_message(spine.workspace_id, spine.user_id, chat, msg)
        .await
        .unwrap();
    let run_id = spine.run_id(chat).await;
    let turn = spine.settled_turn(run_id, 1).await;
    let reply = spine.reply(turn.id).await;
    assert!(
        !spine
            .workspace(run_id)
            .join(".vesper-run/attachments/turn-1/escape.txt")
            .exists()
    );
    spine.stop().await;
    assert!(reply.contains("archive-marker"), "zip reply: {reply}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_honors_session_rollover_once() {
    let specs = Arc::new(Mutex::new(Vec::new()));
    let Some(spine) = Spine::start_with_executor(Some(Arc::new(RecordingTurnExecutor {
        specs: Arc::clone(&specs),
        context_per_turn: 0,
    })))
    .await
    else {
        return;
    };
    let chat = spine.new_chat("Fresh session").await;
    spine.post(chat, "first").await;
    let run_id = spine.run_id(chat).await;
    spine.settled_turn(run_id, 1).await;
    sqlx::query("UPDATE runs SET rollover_requested=true, harness_session_id='old', context_tokens=321 WHERE id=$1")
        .bind(run_id).execute(&spine.pool).await.unwrap();
    spine.post(chat, "continue here").await;
    spine.settled_turn(run_id, 2).await;
    let saved: String = sqlx::query_scalar(
        "SELECT t.input_message FROM run_turns t JOIN runs r ON r.id=t.run_id
         WHERE t.run_id=$1 AND t.seq=2 AND NOT r.rollover_requested
         AND r.harness_session_id IS NULL AND r.context_tokens=0",
    )
    .bind(run_id)
    .fetch_one(&spine.pool)
    .await
    .expect("reset session and save retry brief");
    spine.post(chat, "again").await;
    spine.settled_turn(run_id, 3).await;
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_events WHERE run_id=$1 AND type='lifecycle'
         AND payload->>'state'='session_rollover' AND payload->>'context_tokens'='321'",
    )
    .bind(run_id)
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    spine.stop().await;
    let turns = specs.lock().unwrap();
    let intro = vesper_runner::engine::rollover::ROLLOVER_INTRO;
    assert_eq!(turns[1].resume_session_id, None);
    assert!(saved.starts_with(intro));
    assert!(turns[1].prompt.starts_with(&saved));
    assert!(turns[1].prompt.contains("continue here"));
    assert!(!turns[2].prompt.contains(intro));
    assert_eq!(events, 1);
}

// Display guidance is standing: nothing about the person's words may add,
// drop or change it. Two unrelated chats must reach the harness with
// byte-identical instructions and a prompt that is the user's own text and
// nothing else (the fake chat harness echoes the prompt it receives).
#[tokio::test]
async fn golden_spine_display_guidance_is_prompt_independent() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    let questions = [
        "Compare the Sony WH-1000XM6 and Bose QC Ultra",
        "Write a haiku about rain",
    ];
    let mut replies = Vec::new();
    let mut instructions = Vec::new();
    for question in questions {
        let chat = spine.new_chat("Display guidance").await;
        spine.post(chat, question).await;
        let run = spine.run_id(chat).await;
        let turn = spine.settled_turn(run, 1).await;
        assert_eq!(turn.exit_code, Some(0), "{turn:?}");
        let reply = spine.reply(turn.id).await;
        assert!(reply.contains(question), "{reply}");
        assert!(!reply.contains("## Vesper display reference"), "{reply}");
        // Mask the question and the per-chat session id.
        let masked = reply.replace(question, "<question>");
        let (head, tail) = masked.split_once("session=").expect("a session id");
        let tail = tail.split_once(',').expect("a session id end").1;
        replies.push(format!("{head}{tail}"));
        let ws = spine.workspace(run);
        let read = |rel: &str| std::fs::read_to_string(ws.join(rel)).unwrap_or_default();
        let rules = read(".agents/rules/vesper-01.md");
        let section = read(".vesper-run/agents-section.md");
        assert!(!rules.is_empty() && !section.is_empty(), "{}", ws.display());
        assert!(!rules.contains("display reference for this turn"));
        instructions.push((rules, section));
    }
    assert_eq!(
        replies[0], replies[1],
        "the prompt differs beyond the question"
    );
    assert_eq!(
        instructions[0], instructions[1],
        "standing instructions changed with the prompt"
    );
    spine.stop().await;
}

// Every chat is granted native web search (`runs/chat.rs`), but the node
// rebuilt the harness options without it, so Claude Code launched with
// WebSearch and WebFetch disallowed while its instructions promised them.
#[tokio::test]
async fn golden_spine_chat_turns_launch_with_native_web_tools() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    let args = spine._dir.path().join("claude-args");
    std::fs::write(
        spine._dir.path().join("harness-env"),
        format!("printf '%s\\n' --- \"$@\" >> '{}'\n", args.display()),
    )
    .unwrap();
    let chat = spine.new_chat("Web tools").await;
    spine.post(chat, "What cars would you recommend?").await;
    let run = spine.run_id(chat).await;
    let turn = spine.settled_turn(run, 1).await;
    assert_eq!(turn.exit_code, Some(0), "{turn:?}");
    let recorded = std::fs::read_to_string(&args).unwrap();
    let launch: Vec<&str> = recorded
        .split("---\n")
        .map(|argv| argv.lines().collect::<Vec<_>>())
        .find(|argv| argv.contains(&"--mcp-config"))
        .expect("a chat launch");
    let after = |flag: &str| {
        launch
            .iter()
            .position(|a| *a == flag)
            .map_or("", |i| launch[i + 1])
    };
    assert!(after("--allowedTools").contains("WebSearch"), "{launch:?}");
    assert!(
        !after("--disallowedTools").contains("WebSearch"),
        "{launch:?}"
    );
    spine.stop().await;
}

// Plan mode must narrow the real launch, not just the stored spec: the
// segment keeps `sandbox=workspace-write` (so the chat keeps its session),
// and the node turns `plan_mode` into a read-only launch each turn. A warm
// session from a Build turn must not carry a Plan turn either.
#[tokio::test]
async fn golden_spine_plan_mode_launches_read_only_on_the_same_segment() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    sqlx::query("UPDATE personas SET can_code = true WHERE workspace_id = $1")
        .bind(spine.workspace_id)
        .execute(&spine.pool)
        .await
        .unwrap();
    let args = spine._dir.path().join("claude-args");
    std::fs::write(
        spine._dir.path().join("harness-env"),
        format!("printf '%s\\n' --- \"$@\" >> '{}'\n", args.display()),
    )
    .unwrap();
    let launches = || -> Vec<Vec<String>> {
        std::fs::read_to_string(&args)
            .unwrap_or_default()
            .split("---\n")
            .map(|argv| argv.lines().map(str::to_owned).collect::<Vec<_>>())
            .filter(|argv| argv.iter().any(|a| a == "--mcp-config"))
            .collect()
    };
    let after = |launch: &[String], flag: &str| {
        launch
            .iter()
            .position(|a| a == flag)
            .map_or(String::new(), |i| launch[i + 1].clone())
    };
    let chat = spine.new_space_chat("Plan mode").await;
    let send = |body: &'static str, plan: Option<bool>| {
        let mut msg = ChatMessageInput::default();
        msg.body = body.into();
        msg.plan = plan;
        msg.delivery_id = Some(Uuid::new_v4());
        spine
            .runs
            .post_chat_message(spine.workspace_id, spine.user_id, chat, msg)
    };

    send("Look around the repo.", None)
        .await
        .expect("build turn");
    let run = spine.run_id(chat).await;
    assert_eq!(spine.settled_turn(run, 1).await.exit_code, Some(0));
    let build = launches().pop().expect("a build launch");
    assert!(
        after(&build, "--allowedTools").contains("Edit"),
        "{build:?}"
    );

    send("Plan the migration.", Some(true))
        .await
        .expect("plan turn");
    assert_eq!(spine.run_id(chat).await, run, "same segment");
    assert_eq!(spine.settled_turn(run, 2).await.exit_code, Some(0));
    let plan = launches();
    assert_eq!(plan.len(), 2, "a Plan turn needs its own read-only launch");
    let plan = plan.last().unwrap();
    assert!(!after(plan, "--allowedTools").contains("Edit"), "{plan:?}");
    assert!(
        after(plan, "--disallowedTools").contains("Edit"),
        "{plan:?}"
    );

    let follows_up = "follows up on your plan";
    let first = spine.reply(spine.settled_turn(run, 2).await.id).await;
    assert!(!first.contains(follows_up), "{first}");
    // A message after the plan discusses it: the agent amends that plan.
    send("Keep the macOS build out of the matrix.", None)
        .await
        .expect("follow-up turn");
    let follow_up = spine.settled_turn(run, 3).await;
    assert_eq!(follow_up.exit_code, Some(0));
    let amended = spine.reply(follow_up.id).await;
    assert!(amended.contains(follows_up), "{amended}");

    send("Execute the plan.", Some(false))
        .await
        .expect("execute turn");
    assert_eq!(spine.run_id(chat).await, run, "same segment");
    let executed = spine.settled_turn(run, 4).await;
    assert_eq!(executed.exit_code, Some(0));
    let executed = spine.reply(executed.id).await;
    assert!(!executed.contains(follows_up), "{executed}");
    let execute = launches().pop().expect("an execute launch");
    assert!(
        after(&execute, "--allowedTools").contains("Edit"),
        "{execute:?}"
    );

    // Each reply carries the mode its own turn ran in, not the chat's
    // current one: only the Plan turn's reply is marked, and it finished.
    let transcript = spine
        .api_get(&format!("/api/v1/chats/{chat}/messages"))
        .await;
    let replies: Vec<_> = transcript["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "assistant")
        .map(|m| (m["plan_mode"].clone(), m["plan_finished"].clone()))
        .collect();
    use serde_json::Value::{Bool, Null};
    assert_eq!(
        replies,
        [
            (Null, Null),
            (Bool(true), Bool(true)),
            (Bool(true), Bool(true)),
            (Null, Null)
        ],
        "{transcript}"
    );
    spine.stop().await;
}

#[tokio::test]
#[ignore = "live public sources in a disposable loopback app"]
async fn golden_spine_plain_replies_gain_current_turn_resources() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    // The normal echo would return the example itself. Force plain prose so
    // this exercises recovery from a missing block, including on the second turn.
    std::fs::write(spine._dir.path().join("harness-env"), r#"
echo '{"type":"assistant","session_id":"plain-session","message":{"content":[{"type":"text","text":"A plain answer."}]}}'
echo '{"type":"result","subtype":"success","session_id":"plain-session","result":"A plain answer."}'
exit 0
"#).unwrap();
    let chat = spine.new_chat("Visuals").await;
    spine.post(chat, "Weather in Portland oregon").await;
    let run = spine.run_id(chat).await;
    let first = spine.settled_turn(run, 1).await;
    let body = spine.reply(first.id).await;
    assert!(body.starts_with("```ui") && body.contains("Oregon") && body.contains("celsius"));
    assert!(body.ends_with("A plain answer."));
    spine
        .post(
            chat,
            "Compare Dua Lipa’s albums Future Nostalgia and Radical Optimism.",
        )
        .await;
    let second = spine.settled_turn(run, 2).await;
    let body = spine.reply(second.id).await;
    assert!(body.contains("mzstatic.com") && !body.contains("celsius"));
    spine
        .post(chat, "Just text. Compare Dua Lipa’s albums.")
        .await;
    let third = spine.settled_turn(run, 3).await;
    assert_eq!(spine.reply(third.id).await.trim(), "A plain answer.");
    spine.stop().await;
}

#[tokio::test]
async fn golden_spine_settled_replies_get_no_server_chosen_photos() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    // Photos come only from blocks the model writes. The retired settlement
    // photo pass chose pictures from the question and stored them on the
    // reply (`{"v":1,"items":[]}` even when it chose none, within a second
    // for a factual follow-up). Nothing may write that column any more.
    let chat = spine.new_chat("Photos").await;
    spine.post(chat, "Tell me about Florence Pugh").await;
    let run_id = spine.run_id(chat).await;
    spine.settled_turn(run_id, 1).await;
    spine.post(chat, "How old is she?").await;
    spine.settled_turn(run_id, 2).await;
    // Give an off-path writer the time the old pass needed.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let rows: Vec<(String, Option<serde_json::Value>)> = sqlx::query_as(
        "SELECT body_md, photos FROM chat_messages WHERE session_id=$1 AND role='assistant' ORDER BY seq",
    )
    .bind(chat)
    .fetch_all(&spine.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    for (body, photos) in rows {
        assert!(!body.trim().is_empty());
        assert_eq!(photos, None, "{body}");
    }
    spine.stop().await;
}

#[tokio::test]
async fn golden_spine_binds_only_this_turns_generated_images() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    sqlx::query("UPDATE personas SET can_generate_images=true WHERE workspace_id=$1")
        .bind(spine.workspace_id)
        .execute(&spine.pool)
        .await
        .unwrap();
    let chat = spine
        .runs
        .start_chat(
            spine.workspace_id,
            spine.user_id,
            ChatInput {
                title: "Image delivery".into(),
                harness: "codex".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .id;
    spine.post(chat, "sh: mkdir -p .vesper-run/outbox && printf 'GIF89a1234' > .vesper-run/outbox/demo.gif && echo nope > .vesper-run/outbox/bad.png && echo drew").await;
    let run = spine.run_id(chat).await;
    let turn = spine.settled_turn(run, 1).await;
    assert_eq!(turn.exit_code, Some(0), "{turn:?}");
    let failed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM run_events WHERE run_id=$1 AND type='lifecycle'
         AND payload->>'state'='chat_images_failed')",
    )
    .bind(run)
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    assert!(
        !failed,
        "the prepared outbox must be readable on this platform"
    );
    let images: Vec<(String,String,Uuid)> = sqlx::query_as("SELECT a.filename,a.content_type,m.run_turn_id FROM chat_attachments a JOIN chat_messages m ON m.id=a.message_id WHERE m.session_id=$1 AND a.source='generated'")
        .bind(chat).fetch_all(&spine.pool).await.unwrap();
    assert_eq!(
        images,
        vec![("demo.gif".into(), "image/gif".into(), turn.id)]
    );
    spine
        .post(
            chat,
            "sh: mv .vesper-run/outbox .vesper-run/saved && echo ok",
        )
        .await;
    let next = spine.settled_turn(run, 2).await;
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM chat_attachments a JOIN chat_messages m ON m.id=a.message_id WHERE m.run_turn_id=$1").bind(next.id).fetch_one(&spine.pool).await.unwrap();
    assert_eq!(count, 0);
    let warnings: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_events WHERE run_id=$1 AND type='lifecycle'
         AND payload->>'state'='chat_images_failed'",
    )
    .bind(run)
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    assert_eq!(warnings, 1, "a missing prepared outbox must be reported");
    spine.stop().await;
}

/// A generate_image request queued during a Node Link turn reaches the
/// control plane's image worker after the reply settles: settlement must not
/// fail it as "the image step never ran". With no Gemini key configured the
/// worker fails it for that reason instead, and queues the follow-up turn.
#[tokio::test]
async fn golden_spine_settled_turn_hands_queued_images_to_the_image_worker() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    let chat = spine.new_chat("Queued image").await;
    spine.post(chat, "sh: sleep 2 && echo trying").await;
    let run = spine.run_id(chat).await;
    // The request comes from the turn's generate_image call, so the job
    // must exist while the turn is still running.
    let turn_id: Uuid = tokio::time::timeout(TURN_TIMEOUT, async {
        loop {
            let running: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM run_turns WHERE run_id = $1 AND seq = 1 AND status = 'running'",
            )
            .bind(run)
            .fetch_optional(&spine.pool)
            .await
            .unwrap();
            if let Some(id) = running {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the turn starts");
    let job: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_image_jobs (workspace_id, run_id, turn_id, chat_id, prompt, model, harness)
         VALUES ($1, $2, $3, $4, 'a lighthouse at dusk', 'gem-img', 'gemini') RETURNING id",
    )
    .bind(spine.workspace_id)
    .bind(run)
    .bind(turn_id)
    .bind(chat)
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    let turn = spine.settled_turn(run, 1).await;
    assert_eq!(turn.exit_code, Some(0), "{turn:?}");

    let (state, error) = tokio::time::timeout(TURN_TIMEOUT, async {
        loop {
            let row: (String, Option<String>) =
                sqlx::query_as("SELECT state, error FROM chat_image_jobs WHERE id = $1")
                    .bind(job)
                    .fetch_one(&spine.pool)
                    .await
                    .unwrap();
            if row.0 != "queued" && row.0 != "running" {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the image worker finishes the job");
    assert_eq!(state, "failed");
    assert_ne!(
        error.as_deref(),
        Some("the image step never ran"),
        "settlement must leave the job to the image worker"
    );
    let followup = spine.settled_turn(run, 2).await;
    let trigger: String = sqlx::query_scalar("SELECT trigger FROM run_turns WHERE id = $1")
        .bind(followup.id)
        .fetch_one(&spine.pool)
        .await
        .unwrap();
    assert_eq!(trigger, "image_followup");
    spine.stop().await;
}

#[tokio::test]
async fn golden_spine_goal_mode_worker_verifier_countdown_loop() {
    use vesper_runner::runs::goals::{GoalCriterion, GoalRunCreateInput};

    let Some(spine) = Spine::start().await else {
        return;
    };
    let chat = spine.new_chat("Goal Mode Spine").await;
    let created = spine
        .runs
        .create_and_start_goal_run(
            spine.workspace_id,
            chat,
            GoalRunCreateInput {
                title: "Port sync engine".to_string(),
                original_prompt: "Port sync engine and verify all gates".to_string(),
                criteria: vec![
                    GoalCriterion {
                        id: "c1".to_string(),
                        text: "Core logic ported".to_string(),
                        source: "your message".to_string(),
                        status: "pending".to_string(),
                        evidence: String::new(),
                    },
                    GoalCriterion {
                        id: "c2".to_string(),
                        text: "PR gates pass".to_string(),
                        source: "Space PR gates".to_string(),
                        status: "pending".to_string(),
                        evidence: String::new(),
                    },
                ],
                verifier_persona_id: None,
                verifier_harness: Some("codex".to_string()),
                verifier_model: None,
                verifier_effort: None,
                protected_paths: None,
                max_iterations: Some(5),
                max_tokens: None,
                max_spend_usd: None,
                max_wall_clock_sec: None,
                stall_threshold: None,
                auto_continue_sec: Some(1),
                proposal_id: None,
                standing: Default::default(),
            },
        )
        .await
        .expect("create and start goal run");
    assert_eq!(
        created.goal.as_ref().map(|g| g.status.as_str()),
        Some("running_worker")
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut last_state = None;
    while tokio::time::Instant::now() < deadline {
        let state = spine
            .runs
            .get_goal_state_for_chat(spine.workspace_id, chat)
            .await
            .expect("get goal state");
        let done = state.goal.as_ref().is_some_and(|g| g.status == "done");
        last_state = Some(state);
        if done {
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let state = last_state.expect("goal state polled");
    let goal = state.goal.as_ref().expect("goal present");
    assert_eq!(
        goal.status, "done",
        "expected Goal run to complete after 2 iterations via verifier + countdown sweeper; state={state:?}"
    );
    assert_eq!(
        state.iterations.len(),
        2,
        "expected 2 iterations: {state:?}"
    );
    assert_eq!(state.iterations[0].criteria_met_count, 1);
    assert_eq!(state.iterations[1].criteria_met_count, 2);
    assert_eq!(state.iterations[1].verdict_status, "met");
    spine.stop().await;
}

/// A standing goal (the Wisp loop): the release wake ends quiet and parks;
/// a matching PR event wakes it and its verifier notifies; an event that
/// arrives mid-wake is queued and starts the next wake once it parks.
#[tokio::test]
async fn golden_spine_standing_goal_wakes_on_events_and_parks() {
    use vesper_runner::runs::automations::AutomationEventInput;
    use vesper_runner::runs::goals::{
        GoalRunCreateInput, GoalStateBundle, StandingGoalInput, WakeSourceInput,
    };

    let Some(spine) = Spine::start().await else {
        return;
    };
    let chat = spine.new_chat("Standing Goal Spine").await;
    spine
        .runs
        .update_wisp_settings(spine.workspace_id, spine.user_id, true, 0)
        .await
        .expect("opt in to Wisps");
    spine
        .runs
        .create_and_start_goal_run(
            spine.workspace_id,
            chat,
            GoalRunCreateInput {
                title: "Watch CI".to_string(),
                original_prompt: "Tell me when CI fails on my PRs".to_string(),
                verifier_harness: Some("codex".to_string()),
                standing: StandingGoalInput {
                    lifetime: Some("standing".to_string()),
                    notify_policy: Some(serde_json::json!("when CI fails")),
                    wake_sources: vec![WakeSourceInput {
                        kind: "trigger".to_string(),
                        trigger_kind: "pr_event".to_string(),
                        filter: [("event_type".to_string(), "ci_failed".to_string())].into(),
                        ..WakeSourceInput::default()
                    }],
                    ..StandingGoalInput::default()
                },
                ..GoalRunCreateInput::default()
            },
        )
        .await
        .expect("create standing goal");

    let parked_after = |n: usize| {
        let runs = &spine.runs;
        let ws = spine.workspace_id;
        async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            let mut last: Option<GoalStateBundle> = None;
            while tokio::time::Instant::now() < deadline {
                let state = runs
                    .get_goal_state_for_chat(ws, chat)
                    .await
                    .expect("goal state");
                let parked = state
                    .goal
                    .as_ref()
                    .is_some_and(|g| g.status == "waiting_wake")
                    && state.iterations.len() == n
                    && state.iterations.iter().all(|i| !i.wake_verdict.is_empty());
                if parked {
                    return state;
                }
                last = Some(state);
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            panic!("standing goal never parked after wake {n}: {last:?}");
        }
    };
    let pr_event = |dedup: &str, summary: &str| AutomationEventInput {
        workspace_id: spine.workspace_id,
        kind: "pr_event".to_string(),
        dedup_key: dedup.to_string(),
        summary: summary.to_string(),
        payload: serde_json::json!({"event_type": "ci_failed", "repo": "acme/app", "pr_number": 7})
            .as_object()
            .cloned(),
        ..AutomationEventInput::default()
    };

    // 1. Release wake: nothing to report, parked quietly.
    let state = parked_after(1).await;
    assert_eq!(state.iterations[0].wake_source, "release");
    assert_eq!(state.iterations[0].wake_verdict, "quiet");
    assert_eq!(state.goal.as_ref().unwrap().quiet_wakes, 1);

    // 2. CI fails: the trigger wakes it and the verifier notifies. A second
    //    failure lands while that wake runs, so it is queued, not lost.
    spine
        .runs
        .emit_event(pr_event("ci-1", "CI failed on acme/app#7 ping-me"))
        .await
        .expect("emit");
    spine
        .runs
        .emit_event(pr_event("ci-2", "CI failed again on acme/app#7"))
        .await
        .expect("emit");
    let state = parked_after(3).await;
    assert_eq!(state.iterations[1].wake_source, "trigger");
    assert_eq!(state.iterations[1].wake_verdict, "notify");
    assert_eq!(state.iterations[2].wake_source, "trigger");
    assert_eq!(state.iterations[2].wake_verdict, "quiet");
    let outcomes: Vec<_> = state
        .wake_events
        .iter()
        .map(|e| e.outcome.as_str())
        .collect();
    assert_eq!(
        outcomes.iter().filter(|o| **o == "started").count(),
        3,
        "{outcomes:?}"
    );

    // 3. A redelivered event changes nothing.
    spine
        .runs
        .emit_event(pr_event("ci-1", "CI failed on acme/app#7 ping-me"))
        .await
        .expect("emit");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let state = spine
        .runs
        .get_goal_state_for_chat(spine.workspace_id, chat)
        .await
        .expect("goal state");
    assert_eq!(state.iterations.len(), 3);
    let goal = state.goal.unwrap();
    assert_eq!(goal.status, "waiting_wake");

    // A real trigger and an explicit manual wake both stop at the same boundary.
    spine
        .runs
        .update_wisp_settings(spine.workspace_id, spine.user_id, false, 1)
        .await
        .expect("turn Wisps off");
    spine
        .runs
        .emit_event(pr_event("ci-3", "CI failed while off"))
        .await
        .expect("emit");
    assert!(
        spine
            .runs
            .wake_goal_now(spine.workspace_id, goal.id, true, None)
            .await
            .is_err()
    );
    let state = spine
        .runs
        .get_goal_state_for_chat(spine.workspace_id, chat)
        .await
        .expect("goal state");
    assert_eq!(state.goal.unwrap().status, "paused_user");
    assert_eq!(state.iterations.len(), 3);
    spine.stop().await;
}
mod control_plane;
mod image_inputs;
mod workflow_images;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_instant_chat_reuses_only_a_live_authorized_session() {
    let Some(spine) = Spine::configured(None, None, true).await else {
        return;
    };
    // A deterministic bidirectional CLI. It has no state outside the
    // process, so only an actual reuse can produce "answer 2".
    std::fs::write(spine._dir.path().join("harness-env"), r#"
[ -z "$VESPER_TURN_PROMPT" ] || exit 10
read -r init || exit 11
touch "$FAKE_HARNESS_HOLD.started"
echo '{"type":"control_response","response":{"request_id":"init-1","subtype":"success"}}'
n=0
while read -r prompt; do
    n=$((n + 1))
    printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"answer \n~~~recommend\nhttps://example.org/live\nA link\n~~~\n~~~ui\n<Image url=\"https://example.org/live\"/>\n~~~\nSources:\n1. https://example.org/part"}}}'
    while [ ! -f "$FAKE_HARNESS_HOLD" ]; do sleep 0.02; done
    echo '{"type":"control_request","request_id":"permit","request":{"subtype":"can_use_tool","tool_name":"mcp__vesper__whoami","input":{}}}'
    read -r verdict || exit 12
    case "$verdict" in *'"behavior":"allow"'*) ;; *) exit 13 ;; esac
    printf '{"type":"assistant","session_id":"test-session","message":{"content":[{"type":"text","text":"answer %s"}]}}\n' "$n"
    printf '{"type":"result","subtype":"success","session_id":"test-session","result":"answer %s"}\n' "$n"
done
exit 0
"#).unwrap();
    use futures_util::StreamExt as _;
    let mut stream = spine.hub.subscribe().unwrap();
    let input = ChatInput::default();
    use serde_json::{Value, json};
    let client = reqwest::Client::new();
    let url = format!("{}/api/v1/chats", spine.base_url);
    let invalid = client
        .post(format!("{url}/prepare"))
        .json(&json!({"message":"unsent"}))
        .send()
        .await
        .unwrap();
    assert!(invalid.status().is_client_error());
    let reserved: Value = client
        .post(format!("{url}/prepare"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let chat: Uuid = serde_json::from_value(reserved["chat_id"].clone()).unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while !spine.hold.with_extension("started").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("empty handshake before Send");
    let run = spine.run_id(chat).await;
    assert!(
        vesper_runner::store::runs::list_turns(&spine.pool, run)
            .await
            .unwrap()
            .is_empty()
    );
    let dormant: bool =
        sqlx::query_scalar("SELECT preparation_only FROM agent_tokens WHERE run_id=$1")
            .bind(run)
            .fetch_one(&spine.pool)
            .await
            .unwrap();
    assert!(dormant);
    assert!(
        spine
            .runs
            .claim_prepared_chat(
                spine.workspace_id,
                spine.user_id,
                chat,
                &ChatInput {
                    temporary: true,
                    ..Default::default()
                }
            )
            .await
            .unwrap()
            .is_none()
    );
    let claimed: Value = client
        .post(&url)
        .json(&json!({"prepared_chat_id":chat,"title":"Instant session"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(claimed["id"], chat.to_string());
    assert_eq!(claimed["title"], "Instant session");
    assert!(
        spine
            .runs
            .claim_prepared_chat(spine.workspace_id, spine.user_id, chat, &input)
            .await
            .unwrap()
            .is_none()
    );
    spine.post(chat, "first").await;
    let run = spine.run_id(chat).await;
    // The CLI cannot finish until the first chunk reaches the SSE hub.
    let turn_id = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let frame = stream.next().await.unwrap();
            if let Some(data) = frame.strip_prefix("data:") {
                let ev: serde_json::Value = serde_json::from_str(data.trim()).unwrap();
                if ev["type"] == "chat.delta" && ev["chat_id"] == chat.to_string() {
                    assert!(ev["delta"].as_str().unwrap().starts_with("answer "));
                    break ev["turn_id"].as_str().unwrap().to_owned();
                }
            }
        }
    })
    .await
    .expect("streamed text before completion");
    // Resolve only a completed link from the server's own stream. Seed the
    // cache so no HTTP request leaves this fixture, even on a regression.
    for link in ["https://example.org/live", "https://example.org/part"] {
        sqlx::query("INSERT INTO link_previews (workspace_id,url,kind,title) VALUES ($1,$2,'site','Preview')")
            .bind(spine.workspace_id).bind(link).execute(&spine.pool).await.unwrap();
    }
    let preview = format!("{url}/{chat}/turns/{turn_id}/link-previews");
    let cards: Value = client
        .get(&preview)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cards["previews"].as_array().unwrap().len(), 1);
    assert_eq!(cards["previews"][0]["url"], "https://example.org/live");
    let wrong_chat = format!("{url}/{}/turns/{turn_id}/link-previews", Uuid::now_v7());
    assert_eq!(client.get(wrong_chat).send().await.unwrap().status(), 404);
    std::fs::write(&spine.hold, "").unwrap();
    for (seq, expected) in [(1, "answer 1"), (2, "answer 2"), (3, "answer 1")] {
        if seq == 3 {
            sqlx::query("UPDATE agent_tokens SET revoked_at=now() WHERE run_id=$1")
                .bind(run)
                .execute(&spine.pool)
                .await
                .unwrap();
        }
        if seq > 1 {
            spine.post(chat, "continue").await;
        }
        let turn = spine.settled_turn(run, seq).await;
        assert_eq!(turn.exit_code, Some(0));
        let timing: serde_json::Value = sqlx::query_scalar(
            "SELECT payload FROM run_events WHERE run_id=$1 AND type='lifecycle' AND payload->>'state'='turn_timing' ORDER BY seq DESC LIMIT 1"
        ).bind(run).fetch_one(&spine.pool).await.unwrap();
        assert_eq!(timing["warm_session"], seq != 3, "turn {seq}: {timing}");
        // The dispatcher's claim-to-send time reaches the stored timing and
        // its send-to-end total.
        let ms = |field: &str| timing[field].as_i64().unwrap_or(-1);
        assert!(ms("dispatch_ms") >= 0, "turn {seq}: {timing}");
        assert_eq!(
            ms("total_ms"),
            ms("queue_wait_ms") + ms("dispatch_ms") + ms("node_total_ms"),
            "turn {seq}: {timing}"
        );
        for field in ["process_spawn_ms", "open_session_ms", "prepare_model_ms"] {
            assert_eq!(timing[field].is_number(), seq == 3, "turn {seq}: {timing}");
        }
        if seq == 1 {
            assert_eq!(timing["session_mode"], "prepared");
        }
        assert_eq!(spine.reply(turn.id).await.trim(), expected);
    }
    // Simulate the scheduler moving a follow-up to a node without
    // the CLI's disk history. The handoff must exclude later messages.
    use vesper_runner::engine::turn_compiler::{CompileTurnInput, TurnCompiler};
    let saved = vesper_runner::store::runs::get_run(&spine.pool, run, spine.workspace_id)
        .await
        .unwrap()
        .unwrap();
    let second = spine.settled_turn(run, 2).await;
    let turn = vesper_runner::store::runner::get_turn(&spine.pool, second.id)
        .await
        .unwrap()
        .unwrap();
    let mut input = CompileTurnInput::from_run_and_turn(&saved, &turn, Some(chat));
    assert!(input.resume_session_id.is_some());
    input.node_changed = true;
    let spec = TurnCompiler::new(spine.pool.clone(), None, "http://localhost")
        .with_instant_chat(true)
        .compile(input)
        .await
        .unwrap();
    assert!(spec.resume_session_id.is_none());
    assert!(spec.warm_prompt.is_none());
    assert!(spec.prompt.contains("answer 1"));
    assert!(!spec.prompt.contains("answer 2"));
    spine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_non_prepared_chat_warms_on_turn_1_and_reuses_across_effort_change() {
    let Some(spine) = Spine::configured(None, None, true).await else {
        return;
    };
    std::fs::write(
        spine._dir.path().join("harness-env"),
        r#"
[ -z "$VESPER_TURN_PROMPT" ] || exit 10
read -r init || exit 11
echo '{"type":"control_response","response":{"request_id":"init-1","subtype":"success"}}'
n=0
while read -r line; do
    case "$line" in
        *'"type":"control_request"'*)
            req_id=$(printf '%s\n' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
            printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success"}}\n' "$req_id"
            continue
            ;;
    esac
    n=$((n + 1))
    printf '{"type":"assistant","session_id":"warm-session","message":{"content":[{"type":"text","text":"reply %s"}]}}\n' "$n"
    printf '{"type":"result","subtype":"success","session_id":"warm-session","result":"reply %s"}\n' "$n"
done
exit 0
"#,
    )
    .unwrap();
    let chat = spine.new_chat("Unprepared warm reuse").await;
    // Turn 1: fresh non-prepared chat (assigned_node_id starts NULL).
    // Must still open a warm session instead of running one_shot.
    spine
        .post(chat, "Explain the turn spine in detail with tradeoffs")
        .await;
    let run = spine.run_id(chat).await;
    let t1 = spine.settled_turn(run, 1).await;
    assert_eq!(t1.exit_code, Some(0));
    assert_eq!(spine.reply(t1.id).await.trim(), "reply 1");
    let timing1: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM run_events WHERE run_id=$1 AND type='lifecycle' AND payload->>'state'='turn_timing' ORDER BY seq DESC LIMIT 1",
    )
    .bind(run)
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    assert_eq!(timing1["session_mode"], "opened", "turn 1: {timing1}");

    // Turn 2: short message changes auto-effort; must reuse Turn 1's warm session.
    spine.post(chat, "thanks").await;
    let t2 = spine.settled_turn(run, 2).await;
    assert_eq!(t2.exit_code, Some(0));
    assert_eq!(spine.reply(t2.id).await.trim(), "reply 2");
    let timing2: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM run_events WHERE run_id=$1 AND type='lifecycle' AND payload->>'state'='turn_timing' ORDER BY seq DESC LIMIT 1",
    )
    .bind(run)
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    assert_eq!(timing2["warm_session"], true, "turn 2: {timing2}");
    assert_eq!(timing2["session_mode"], "reused", "turn 2: {timing2}");
    spine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_instant_expiry_only_removes_abandoned_reservations() {
    let Some(spine) = Spine::configured(None, None, true).await else {
        return;
    };
    let reserved = spine
        .runs
        .reserve_chat(spine.workspace_id, spine.user_id, ChatInput::default())
        .await
        .unwrap()
        .unwrap();
    let chat = spine.new_chat("Keep me").await;
    sqlx::query(
        "UPDATE chat_sessions SET preparation_expires_at=now()-interval '1 minute' WHERE id=$1",
    )
    .bind(reserved.id)
    .execute(&spine.pool)
    .await
    .unwrap();
    assert!(
        spine
            .runs
            .claim_prepared_chat(
                spine.workspace_id,
                spine.user_id,
                reserved.id,
                &ChatInput::default()
            )
            .await
            .unwrap()
            .is_none()
    );
    spine.runs.sweep_prepared_chats().await.unwrap();
    for (id, keep) in [(chat, true), (reserved.id, false)] {
        assert_eq!(
            vesper_runner::store::chat::get_chat_session(&spine.pool, id, spine.workspace_id)
                .await
                .unwrap()
                .is_some(),
            keep
        );
    }
    spine.stop().await;
}

/// Auto is the quick-answer path, so New Chat warms an Auto chat too: a
/// different first model or effort switches the warm session in place.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_instant_reserves_auto_chats() {
    let Some(spine) = Spine::configured(None, None, true).await else {
        return;
    };
    let reserved = spine
        .runs
        .reserve_chat(
            spine.workspace_id,
            spine.user_id,
            ChatInput {
                model: "auto".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .expect("an Auto chat gets a prepared segment");
    assert!(reserved.auto_model);
    let run = spine.run_id(reserved.id).await;
    assert!(
        vesper_runner::store::runs::list_turns(&spine.pool, run)
            .await
            .unwrap()
            .is_empty(),
        "preparing never enqueues a turn"
    );
    spine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_terminal_targets_exclude_process_runners_and_settled_turns() {
    let Some(spine) = Spine::configured_inner(None, None, false, true, true).await else {
        return;
    };
    let chat = spine.new_chat("Terminal scope").await;
    spine.post(chat, "sh: echo scoped").await;
    let run = spine.run_id(chat).await;
    let turn = spine.settled_turn(run, 1).await;
    let client = reqwest::Client::new();
    let base = format!("{}/api/v1/terminal", spine.base_url);
    let inventory: serde_json::Value = client
        .get(format!("{base}/targets"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inventory["version"], 1);
    assert_eq!(inventory["turns"], serde_json::json!([]));
    let url = format!(
        "{base}/turns/{}?chat={chat}&run={run}&node=offline",
        turn.id
    );
    assert_eq!(
        client.post(&url).send().await.unwrap().status(),
        reqwest::StatusCode::CONFLICT
    );
    spine.stop().await;
}

fn reply_with(spine: &Spine, text: &str) {
    let event = serde_json::json!({"type":"result","subtype":"success","session_id":"image-session","result":text});
    std::fs::write(
        spine._dir.path().join("harness-env"),
        format!("cat <<'RESULT'\n{event}\nRESULT\nexit 0\n"),
    )
    .unwrap();
}

async fn stored_previews(spine: &Spine, turn: Uuid) -> serde_json::Value {
    let id: Uuid = sqlx::query_scalar(
        "SELECT id FROM chat_messages WHERE run_turn_id=$1 AND role='assistant'",
    )
    .bind(turn)
    .fetch_one(&spine.pool)
    .await
    .unwrap();
    let url = format!("{}/api/v1/chat-messages/{id}/link-previews", spine.base_url);
    reqwest::get(url)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn golden_spine_image_previews_follow_the_originating_turn() {
    let Some(spine) = Spine::configured_inner(None, None, false, true, true).await else {
        return;
    };
    let chat = spine.new_chat("Publisher photos").await;
    reply_with(
        &spine,
        r#"```ui
<Image url="https://example.org/car" query="Sports car" />
<Image url="https://example.org/restricted?signature=example" query="Restricted" />
```
Sources:
1. https://example.org/restricted?signature=example"#,
    );
    sqlx::query("INSERT INTO link_previews (workspace_id,url,kind,title,blob_key,image_width,image_height) VALUES ($1,'https://example.org/car','site','Car','fixture',800,450)")
        .bind(spine.workspace_id).execute(&spine.pool).await.unwrap();
    // Even a regression cannot cause a network call in this fixture.
    sqlx::query("INSERT INTO link_previews (workspace_id,url,kind) VALUES ($1,'https://example.org/restricted?signature=example','site')")
        .bind(spine.workspace_id).execute(&spine.pool).await.unwrap();
    for (i, question) in ["Compare these cars", "No web, compare these cars"]
        .iter()
        .enumerate()
    {
        spine.post(chat, question).await;
        let turn = spine
            .settled_turn(spine.run_id(chat).await, i as i32 + 1)
            .await;
        let data = stored_previews(&spine, turn.id).await;
        assert_eq!(
            data["previews"].as_array().unwrap().len(),
            usize::from(i == 0),
            "{question}"
        );
        if i == 0 {
            assert!(
                data["previews"][0]["image_url"]
                    .as_str()
                    .unwrap()
                    .starts_with("/api/v1/link-previews/")
            );
        }
    }
    spine.stop().await;
}

#[tokio::test]
#[ignore = "live Apple catalog in a disposable loopback app"]
async fn golden_spine_album_follow_up_uses_the_named_artist() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    let chat = spine.new_chat("Album covers").await;
    reply_with(&spine, "A pop singer.");
    spine.post(chat, "Tell me about Dua Lipa").await;
    let run = spine.run_id(chat).await;
    spine.settled_turn(run, 1).await;
    reply_with(
        &spine,
        r#"```ui
<Row>
<Image artist="Dua Lipa" query="Dua Lipa" />
<Image artist="Dua Lipa" query="Future Nostalgia" />
<Image artist="Dua Lipa" query="Radical Optimism" />
</Row>
<Tracks artist="Dua Lipa" album="Future Nostalgia" />
```"#,
    );
    spine.post(chat, "compare her albums").await;
    let body = spine.reply(spine.settled_turn(run, 2).await.id).await;
    spine.stop().await;
    assert_eq!(
        vesper_knowledge::linkpreview::previewable(&body).len(),
        3,
        "{body}"
    );
    assert!(body.contains("Physical"));
}

#[tokio::test]
#[ignore = "live manufacturer page in a disposable loopback app"]
async fn golden_spine_publisher_page_serves_cached_image_bytes() {
    let Some(spine) = Spine::configured_inner(None, None, false, true, true).await else {
        return;
    };
    let chat = spine.new_chat("Phone").await;
    reply_with(
        &spine,
        r#"```ui
<Image url="https://www.apple.com/iphone/" query="iPhone" kind="product" />
```"#,
    );
    spine
        .post(
            chat,
            "Show me a phone photo from https://www.apple.com/iphone/",
        )
        .await;
    let turn = spine.settled_turn(spine.run_id(chat).await, 1).await;
    let cards = stored_previews(&spine, turn.id).await;
    let path = cards["previews"][0]["image_url"]
        .as_str()
        .expect("a publisher photo");
    assert!(path.starts_with("/api/v1/link-previews/"));
    let bytes = reqwest::get(format!("{}{path}", spine.base_url))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    let (w, h) = vesper_knowledge::linkpreview::image_dimensions(&bytes).unwrap();
    spine.stop().await;
    assert!(
        w >= 320 && h >= 180,
        "expected a product photo, got {w}x{h}"
    );
}

#[tokio::test]
async fn golden_spine_git_lfs_stages_to_blob_store_then_uploads_on_approval_and_cleans_up() {
    use axum::Router;
    use axum::body::Bytes;
    use axum::routing::{delete, get, post, put};
    use sha2::{Digest as _, Sha256};
    use vesper_core::config::BLOB_LFS_STAGING_BUCKET;
    use vesper_runner::engine::execution::Ctx;
    use vesper_runner::engine::host_backend::HostWorkspaces;
    use vesper_runner::engine::microvm_git::HostGit;
    use vesper_runner::engine::push_staging::{HostGitPusher, staging_branch};
    use vesper_runner::engine::runner_lifecycle::{Blobs, Config as RunnerConfig, RunCtx, Runner};
    use vesper_runner::personas::prgates_policy::PRESET_STANDARD;

    struct SpineBlobs(Arc<blob::Store>);
    impl Blobs for SpineBlobs {
        fn put<'a>(
            &'a self,
            bucket: &'a str,
            key: &'a str,
            body: Vec<u8>,
            content_type: &'a str,
        ) -> BoxFuture<'a, Result<(), vesper_core::error::AppError>> {
            Box::pin(async move {
                let len = body.len() as u64;
                self.0
                    .put(bucket, key, std::io::Cursor::new(body), len, content_type)
                    .await
                    .map_err(|e| vesper_core::error::AppError::internal(e.to_string()))
            })
        }
        fn delete<'a>(
            &'a self,
            bucket: &'a str,
            key: &'a str,
        ) -> BoxFuture<'a, Result<(), vesper_core::error::AppError>> {
            Box::pin(async move {
                self.0
                    .delete(bucket, key)
                    .await
                    .map_err(|e| vesper_core::error::AppError::internal(e.to_string()))
            })
        }
    }

    let Some(spine) = Spine::start().await else {
        return;
    };
    spine
        .blobs
        .ensure_bucket(BLOB_LFS_STAGING_BUCKET)
        .await
        .expect("ensure lfs-staging bucket");

    let run_git = |dir: &Path, args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };

    // Prepare a real chat + run + workspace with an LFS-tracked asset commit.
    let chat_id = spine.new_chat("LFS Game Assets").await;
    let run_id = Uuid::new_v4();
    let agent_id: Uuid = sqlx::query_scalar("SELECT agent_id FROM chat_sessions WHERE id = $1")
        .bind(chat_id)
        .fetch_one(&spine.pool)
        .await
        .expect("chat agent_id");
    let persona_id: Uuid = sqlx::query_scalar(
        "INSERT INTO personas (workspace_id, user_id, name, pr_gates) \
         VALUES ($1, $2, 'LfsTester', $3) RETURNING id",
    )
    .bind(spine.workspace_id)
    .bind(spine.user_id)
    .bind(serde_json::json!({
        "preset": PRESET_STANDARD,
        "build": false,
        "lint": false,
        "tests": false,
        "base_is_current": false,
        "clean_worktree": false,
        "pr_contract": false
    }))
    .fetch_one(&spine.pool)
    .await
    .expect("persona");

    sqlx::query(
        "INSERT INTO runs (id, workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose) \
         VALUES ($1, $2, $3, 'managed', 'running', '{}'::jsonb, 'claude_code', 'claude-sonnet-4-6', 'chat')",
    )
    .bind(run_id)
    .bind(spine.workspace_id)
    .bind(agent_id)
    .execute(&spine.pool)
    .await
    .expect("insert run");
    sqlx::query("UPDATE chat_sessions SET current_run_id = $2 WHERE id = $1")
        .bind(chat_id)
        .bind(run_id)
        .execute(&spine.pool)
        .await
        .expect("bind run");

    let host_root = tempfile::tempdir().expect("host_root");
    let ws = host_root.path().join("workspaces").join(run_id.to_string());
    let bare = host_root.path().join("origin.git");
    let checkout = ws.join("game");
    std::fs::create_dir_all(&ws).unwrap();
    run_git(
        host_root.path(),
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    run_git(
        &ws,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            checkout.to_str().unwrap(),
        ],
    );
    run_git(&checkout, &["config", "user.name", "Judy"]);
    run_git(&checkout, &["config", "user.email", "judy@vesper.local"]);
    std::fs::write(
        checkout.join(".gitattributes"),
        "*.png filter=lfs diff=lfs merge=lfs -text\n",
    )
    .unwrap();
    run_git(&checkout, &["add", ".gitattributes"]);
    run_git(&checkout, &["commit", "-qm", "Enable LFS"]);
    run_git(&checkout, &["push", "-q", "origin", "HEAD:main"]);

    run_git(&checkout, &["checkout", "-q", "-b", "feat/hero-sprite"]);
    let asset_bytes = b"\x89PNG\r\n\x1a\nfake-hero-sprite-sheet-binary-data-0123456789".to_vec();
    let asset_oid = hex::encode(Sha256::digest(&asset_bytes));
    let asset_size = asset_bytes.len() as u64;
    let pointer = format!(
        "version https://git-lfs.github.com/spec/v1\noid sha256:{asset_oid}\nsize {asset_size}\n"
    );
    std::fs::create_dir_all(checkout.join("assets")).unwrap();
    std::fs::write(checkout.join("assets/hero.png"), &pointer).unwrap();
    let lfs_obj = checkout
        .join(".git/lfs/objects")
        .join(&asset_oid[0..2])
        .join(&asset_oid[2..4])
        .join(&asset_oid);
    std::fs::create_dir_all(lfs_obj.parent().unwrap()).unwrap();
    std::fs::write(&lfs_obj, &asset_bytes).unwrap();
    run_git(&checkout, &["add", "assets/hero.png"]);
    run_git(&checkout, &["commit", "-qm", "Add hero sprite sheet"]);

    // Mock GitHub REST + LFS Batch server to verify upload ordering & staging isolation.
    let gh_events = Arc::new(Mutex::new(Vec::<String>::new()));
    let uploaded_bytes = Arc::new(Mutex::new(Vec::<u8>::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let gh_base = format!("http://{}", listener.local_addr().unwrap());

    let ev_batch = Arc::clone(&gh_events);
    let ev_put = Arc::clone(&gh_events);
    let ev_ver = Arc::clone(&gh_events);
    let ev_ref = Arc::clone(&gh_events);
    let up_c = Arc::clone(&uploaded_bytes);
    let oid_c = asset_oid.clone();
    let gh_base_c = gh_base.clone();

    let mock_gh = Router::new()
        .route(
            "/acme/game.git/info/lfs/objects/batch",
            post(move |body: Bytes| {
                let ev = Arc::clone(&ev_batch);
                let oid = oid_c.clone();
                let base = gh_base_c.clone();
                async move {
                    ev.lock().unwrap().push("lfs_batch".to_string());
                    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(parsed["operation"], "upload");
                    let resp = serde_json::json!({
                        "transfer": "basic",
                        "objects": [{
                            "oid": oid,
                            "size": asset_size,
                            "actions": {
                                "upload": { "href": format!("{base}/lfs-upload/{oid}") },
                                "verify": { "href": format!("{base}/lfs-verify") }
                            }
                        }]
                    });
                    axum::Json(resp)
                }
            }),
        )
        .route(
            "/lfs-upload/{oid}",
            put(move |body: Bytes| {
                let ev = Arc::clone(&ev_put);
                let up = Arc::clone(&up_c);
                async move {
                    ev.lock().unwrap().push("lfs_put".to_string());
                    *up.lock().unwrap() = body.to_vec();
                    axum::http::StatusCode::OK
                }
            }),
        )
        .route(
            "/lfs-verify",
            post(move || {
                let ev = Arc::clone(&ev_ver);
                async move {
                    ev.lock().unwrap().push("lfs_verify".to_string());
                    axum::http::StatusCode::OK
                }
            }),
        )
        .route(
            "/repos/acme/game/compare/{spec}",
            get(|| async { axum::Json(serde_json::json!({"behind_by": 0, "ahead_by": 1})) }),
        )
        .route(
            "/repos/acme/game/git/ref/{*rest}",
            get(|| async { axum::http::StatusCode::NOT_FOUND }),
        )
        .route(
            "/repos/acme/game/git/refs",
            post(move || {
                let ev = Arc::clone(&ev_ref);
                async move {
                    ev.lock().unwrap().push("git_ref_create".to_string());
                    (
                        axum::http::StatusCode::CREATED,
                        axum::Json(serde_json::json!({"ref": "refs/heads/feat/hero-sprite"})),
                    )
                }
            }),
        )
        .route(
            "/repos/acme/game/pulls",
            get(|| async { axum::Json(serde_json::json!([])) }).post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    axum::Json(serde_json::json!({
                        "number": 42,
                        "node_id": "PR_42",
                        "html_url": "https://github.com/acme/game/pull/42",
                        "title": "Add hero sprite sheet",
                        "body": "",
                        "draft": false,
                        "state": "open"
                    })),
                )
            }),
        )
        .route(
            "/repos/acme/game/statuses/{sha}",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    axum::Json(serde_json::json!({})),
                )
            }),
        )
        .route(
            "/repos/acme/game/git/refs/{*rest}",
            delete(|| async { axum::http::StatusCode::NO_CONTENT }),
        );
    let gh_task = tokio::spawn(async move {
        axum::serve(listener, mock_gh).await.unwrap();
    });

    // Stage the push via HostGit::stage_on_host against the local bare repo.
    let push_id: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests \
             (workspace_id, user_id, chat_id, run_id, persona_id, agent_id, repo_url, branch, title, state) \
         VALUES ($1, $2, $3, $4, $5, $6, 'https://github.com/acme/game.git', 'feat/hero-sprite', 'Add hero sprite sheet', 'staging') \
         RETURNING id",
    )
    .bind(spine.workspace_id)
    .bind(spine.user_id)
    .bind(chat_id)
    .bind(run_id)
    .bind(persona_id)
    .bind(agent_id)
    .fetch_one(&spine.pool)
    .await
    .expect("insert push_request");

    let backend = Arc::new(HostWorkspaces::new(host_root.path()));
    let mut runner = Runner::new(RunnerConfig::default(), spine.pool.clone(), backend);
    runner.blobs = Some(Arc::new(SpineBlobs(Arc::clone(&spine.blobs))));
    let run_row: vesper_runner::store::models::Run =
        sqlx::query_as("SELECT * FROM runs WHERE id = $1")
            .bind(run_id)
            .fetch_one(&spine.pool)
            .await
            .expect("get run");
    let agent_row: vesper_runner::agents::Agent =
        sqlx::query_as("SELECT * FROM agents WHERE id = $1")
            .bind(agent_id)
            .fetch_one(&spine.pool)
            .await
            .expect("get agent");
    let run_ctx = RunCtx {
        run: run_row,
        label: "lfs-test".to_string(),
        title: "LFS Game Assets".to_string(),
        repo_url: Some("https://github.com/acme/game.git".to_string()),
        default_branch: "main".to_string(),
        agent: agent_row,
        spec: vesper_harness::agentdef::Resolved::default(),
        chat_repo_at_start: None,
        chat_id,
        streamer: None,
        skill_reads: None,
        turn_env: None,
        pr_gate_cache: None,
        remediation_attempt: 0,
    };
    let req_row = vesper_runner::store::code_review::get_push_request(
        &spine.pool,
        push_id,
        spine.workspace_id,
        spine.user_id,
    )
    .await
    .expect("get push_request")
    .expect("row");

    let staged = HostGit
        .stage_on_host(
            &runner,
            &Ctx::default(),
            &run_ctx,
            &req_row,
            "game",
            bare.to_str().unwrap(),
            "test-token",
        )
        .await
        .expect("stage_on_host");

    // 1. Staged push is pending, carries structured LFS diff + lfs_objects manifest,
    //    gates passed (binary_unscanned_files=1, test_paired skipped), blob is in
    //    lfs-staging, and ZERO uploads hit GitHub yet!
    assert_eq!(staged.state, "pending");
    assert_eq!(
        staged.staging_ref.as_deref(),
        Some(staging_branch(push_id).as_str())
    );
    let staged_lfs = vesper_core::lfs::parse_staged_lfs_objects(&staged.lfs_objects);
    assert_eq!(staged_lfs.len(), 1);
    assert_eq!(staged_lfs[0].oid, asset_oid);
    assert_eq!(staged_lfs[0].size, asset_size);
    assert_eq!(staged_lfs[0].path, "assets/hero.png");
    assert!(
        staged.files.to_string().contains("[Git LFS · "),
        "expected structured LFS summary in staged files: {}",
        staged.files
    );
    let gate_json = staged
        .gate_report
        .as_ref()
        .expect("gate_report")
        .to_string();
    assert!(
        gate_json.contains("binary_unscanned_files=1"),
        "expected binary_unscanned_files=1 in gate_report: {gate_json}"
    );
    assert!(
        spine
            .blobs
            .get(BLOB_LFS_STAGING_BUCKET, &staged_lfs[0].blob_key)
            .await
            .is_ok(),
        "LFS blob must be staged in lfs-staging bucket"
    );
    assert!(
        gh_events.lock().unwrap().is_empty(),
        "staging must NOT upload LFS blobs to GitHub before approval"
    );

    // 2. Approve & ship -> uploads LFS batch + PUT + verify BEFORE creating branch ref,
    //    opens PR #42, and cleans up staged blob from lfs-staging!
    let mut db_req: vesper_db::models::PushRequest =
        sqlx::query_as("SELECT * FROM push_requests WHERE id = $1")
            .bind(push_id)
            .fetch_one(&spine.pool)
            .await
            .expect("db push_request");
    db_req.auto = false;
    db_req.decided_at = Some(chrono::Utc::now());

    let gh = vesper_dev::pushreq::GitHub::with_base_url(gh_base, "test-token");
    let ship_res = vesper_dev::pushreq::ship_with_blobs(&gh, Some(&spine.blobs), &db_req)
        .await
        .expect("ship_with_blobs");
    assert_eq!(ship_res.pr_number, 42);
    assert_eq!(*uploaded_bytes.lock().unwrap(), asset_bytes);
    assert_eq!(
        *gh_events.lock().unwrap(),
        vec!["lfs_batch", "lfs_put", "lfs_verify", "git_ref_create"]
    );
    assert!(
        spine
            .blobs
            .get(BLOB_LFS_STAGING_BUCKET, &staged_lfs[0].blob_key)
            .await
            .is_err(),
        "staged LFS blob must be cleaned up after ship"
    );

    gh_task.abort();
    spine.stop().await;
}
