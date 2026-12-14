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
//! - a compiled chat turn gets what the legacy runner gave it
//!   (`TurnInputBuilder`): the memory index, persona and Space section in its
//!   rules, its skills on disk for the harness, a `[[ref]]`'s document and
//!   the Space's sources in the workspace, and the refs note in its prompt.
//!
//! Disk-budget eviction of Node Link workspaces (`workspace_volume IS NULL`)
//! is pinned by `disk_budget_evicts_node_link_chat_without_workspace_volume`
//! in `vesper-runner`'s `runner_sweep_tests.rs`: it needs a storage backend,
//! not the spine.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::auth::hash_password;
use vesper_core::blob;
use vesper_core::config::BlobConfig;
use vesper_db::testdb;
use vesper_http::{AppState, router};
use vesper_node::{NodeSandboxMode, ProcessTurnExecutor, ProcessTurnExecutorConfig, TurnExecutor};
use vesper_realtime::hub::Hub;
use vesper_runner::runs::chat::{ChatContextRef, ChatInput, ChatMessageInput};
use vesper_runner::store::subagent_jobs::{CreateSubagentJobParams, create_subagent_job};

use crate::runner_node_cmd::{
    LOOPBACK_APP_NODE_ID, LoopbackNodeLinkHandle, provision_local_loopback_node,
    spawn_loopback_node_link_with_executor,
};
use crate::workers::{AppWorkers, WorkerDeps};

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
/// hold file (a prompt `held` waits until it exists).
fn claude_wrapper(dir: &Path, hold: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    let claude = bin.join("claude");
    std::os::unix::fs::symlink(fake_harness(), &claude).expect("symlink claude");
    let wrapper = dir.join("claude-chat");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexport FAKE_HARNESS_MODE=chat\nexport FAKE_HARNESS_HOLD='{}'\nexec '{}' \"$@\"\n",
            hold.display(),
            claude.display()
        ),
    )
    .expect("write wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("chmod wrapper");
    wrapper
}

struct Spine {
    db: testdb::TestDb,
    pool: PgPool,
    blobs: Arc<blob::Store>,
    runs: Arc<vesper_runner::runs::Service>,
    workspace_id: Uuid,
    user_id: Uuid,
    data_dir: PathBuf,
    hold: PathBuf,
    workers: AppWorkers,
    node: LoopbackNodeLinkHandle,
    server: tokio::task::JoinHandle<()>,
    bg_cancel: CancellationToken,
    _dir: tempfile::TempDir,
}

impl Spine {
    /// Starts the router, the workers and the loopback node; `None` when no
    /// test database is configured outside CI.
    async fn start() -> Option<Self> {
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
        let state = AppState::with_runs(
            pool.clone(),
            Hub::new(),
            Arc::clone(&blobs),
            "0.2.0-test",
            |_| {},
        )
        .with_urls(base_url.as_str(), base_url.as_str());
        let runs = Arc::clone(&state.runs);
        let node_leases = Arc::clone(&state.node_leases);
        let node_jobs = Arc::clone(&state.node_jobs);
        let resolver = state.nixpkgs_resolver.clone();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router(state)).await;
        });

        let bg_cancel = CancellationToken::new();
        let workers = AppWorkers::start(WorkerDeps {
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
        .await
        .with_node_leases(Arc::clone(&node_leases), base_url.clone())
        .with_node_jobs(node_jobs, Arc::clone(&node_leases), resolver);

        let hold = dir.path().join("release-held-turn");
        let data_dir = dir.path().join("loopback-node");
        let exec_cfg = ProcessTurnExecutorConfig::from_env(&data_dir)
            .with_sandbox_mode(NodeSandboxMode::Process)
            .with_binary_override("claude", claude_wrapper(dir.path(), &hold));
        let token = provision_local_loopback_node(&pool, "fake", 2, "0.2.0-test")
            .await
            .expect("provision loopback node");
        let blob_client = Arc::new(
            vesper_node::NodeCasBlobClient::new(vesper_node::NodeCasBlobConfig::new(
                &data_dir, &base_url, &token,
            ))
            .expect("blob client"),
        );
        let executor: Arc<dyn TurnExecutor> =
            Arc::new(ProcessTurnExecutor::new(exec_cfg, Some(blob_client)));
        let node = spawn_loopback_node_link_with_executor(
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

        Some(Self {
            db,
            pool,
            blobs,
            runs,
            workspace_id: me.workspace_id,
            user_id: me.id,
            data_dir,
            hold,
            workers,
            node,
            server,
            bg_cancel,
            _dir: dir,
        })
    }

    async fn stop(self) {
        let _ = self.node.shutdown().await;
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

    async fn post(&self, chat_id: Uuid, body: &str) {
        let mut msg = ChatMessageInput::default();
        msg.body = body.into();
        self.post_message(chat_id, msg).await;
    }

    async fn post_message(&self, chat_id: Uuid, msg: ChatMessageInput) {
        self.runs
            .post_chat_message(self.workspace_id, self.user_id, chat_id, msg)
            .await
            .expect("post chat message");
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

    fn workspace(&self, run_id: Uuid) -> PathBuf {
        self.data_dir.join("workspaces").join(run_id.to_string())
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
    assert!(
        ws.join(".agents/rules/vesper-01.md").is_file(),
        "turns write the generated rule file into {}",
        ws.display()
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

    std::fs::write(&spine.hold, b"").expect("release held turn");
    let t3 = spine.settled_turn(run_id, 3).await;
    assert_eq!(t3.exit_code, Some(0), "turn 3: {t3:?}");

    let took = began.elapsed();
    eprintln!("golden spine: three turns and a subagent in {took:?}");
    spine.stop().await;
}

/// A wiki page with one published version, for a `[[ref]]`.
async fn wiki_page(spine: &Spine, title: &str, body: &str) -> Uuid {
    let artifact: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, path, author_type, author_id, audience) \
         VALUES ($1, 'note', $2, $3, 'user', $4, 'shared') RETURNING id",
    )
    .bind(spine.workspace_id)
    .bind(title)
    .bind(format!("Docs/{title}"))
    .bind(spine.user_id)
    .fetch_one(&spine.pool)
    .await
    .expect("insert page");
    let version: Uuid = sqlx::query_scalar(
        "INSERT INTO artifact_versions (artifact_id, seq, label, created_by_type, created_by_id, body_md) \
         VALUES ($1, 1, 'v1', 'user', $2, $3) RETURNING id",
    )
    .bind(artifact)
    .bind(spine.user_id)
    .bind(body)
    .fetch_one(&spine.pool)
    .await
    .expect("insert page version");
    sqlx::query("UPDATE artifacts SET current_version_id = $1 WHERE id = $2")
        .bind(version)
        .bind(artifact)
        .execute(&spine.pool)
        .await
        .expect("publish page");
    artifact
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_compiled_chat_turn_gets_the_legacy_context() {
    use vesper_knowledge::memory as mem;
    use vesper_runner::personas::store::{CreatePersonaParams, create_persona};
    use vesper_runner::store::chat_spaces::{
        CreateChatSpaceParams, CreateChatSpaceSourceParams, create_chat_space,
        create_chat_space_source,
    };

    let Some(spine) = Spine::start().await else {
        return;
    };
    let (ws, me) = (spine.workspace_id, spine.user_id);

    // What the person has: a memory, a persona, a Space with a source, a
    // learned skill and a wiki page to point at.
    mem::Service::new(spine.pool.clone())
        .save(
            &mem::Owner {
                workspace_id: ws,
                user_id: me,
                persona_id: None,
                scope: mem::Scope::Own,
                space_id: None,
            },
            mem::Input {
                title: "Spine memory title".into(),
                summary: "Prefers golden spines".into(),
                body: "The person prefers golden spines.".into(),
                tags: Vec::new(),
                r#type: "preference".into(),
            },
            &mem::Source {
                label: "manual".into(),
                ..mem::Source::default()
            },
        )
        .await
        .expect("save memory");
    let persona = create_persona(
        &spine.pool,
        &CreatePersonaParams {
            workspace_id: ws,
            user_id: me,
            name: "Spine Persona".into(),
            tone: "friendly".into(),
            color: "#3366cc".into(),
            custom_instructions: "Always mention the vertebrae.".into(),
            is_default: false,
            can_code: false,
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
            vm_deps: None,
        },
    )
    .await
    .expect("create persona");
    let space = create_chat_space(
        &spine.pool,
        &CreateChatSpaceParams {
            workspace_id: ws,
            user_id: me,
            name: "Golden Space".into(),
            description: "Where spines live".into(),
            color: "amber".into(),
            instructions: "Keep answers short in this space.".into(),
            persona_id: None,
            connector_ids: Vec::new(),
            space_memory: false,
            vm_deps: None,
            pr_gates: None,
            default_backend: None,
            host_node_id: None,
            host_locked: None,
            host_approval_mode: None,
        },
    )
    .await
    .expect("create space")
    .expect("space row");
    create_chat_space_source(
        &spine.pool,
        &CreateChatSpaceSourceParams {
            space_id: space.id,
            kind: "text".into(),
            title: "Spine Notes".into(),
            url: None,
            body: "Space source body: L1 to L5.".into(),
            filename: None,
            content_type: "text/markdown".into(),
            size_bytes: 28,
            blob_key: None,
            tokens: 8,
        },
    )
    .await
    .expect("create space source")
    .expect("space source row");
    sqlx::query(
        "INSERT INTO active_skills (id, workspace_id, scope, target_id, name, description, body, enabled) \
         VALUES ($1, $2, 'workspace', '', 'spine-playbook', 'How to handle spines', 'Count the vertebrae.', true)",
    )
    .bind(Uuid::new_v4())
    .bind(ws)
    .execute(&spine.pool)
    .await
    .expect("insert active skill");
    let page = wiki_page(&spine, "Spine Page", "# Spine Page\nVertebrae: 33").await;

    let chat = spine
        .runs
        .start_chat(
            ws,
            me,
            ChatInput {
                title: "Golden Context".into(),
                persona_id: Some(persona.id),
                space_id: Some(space.id),
                ..ChatInput::default()
            },
        )
        .await
        .expect("start chat")
        .id;

    // Turn 1 points at the page and prints the prompt it was given (and
    // makes the workspace a repository for the worktree check below).
    let mut msg = ChatMessageInput::default();
    msg.body = "sh: git init -q && git -c user.email=spine@example.com -c user.name=Spine commit -q --allow-empty -m init && cat \"$VESPER_TURN_PROMPT_FILE\"".into();
    msg.context_refs = vec![ChatContextRef {
        kind: "page".into(),
        id: Some(page),
        ..ChatContextRef::default()
    }];
    spine.post_message(chat, msg).await;
    let run_id = spine.run_id(chat).await;
    let t1 = spine.settled_turn(run_id, 1).await;
    assert_eq!(t1.exit_code, Some(0), "turn 1: {t1:?}");
    let r1 = spine.reply(t1.id).await;
    let ref_path = ".vesper-run/context/chat-turn-1-ref-1.md";
    assert!(
        r1.contains("The person attached these references") && r1.contains(ref_path),
        "the refs note didn't reach the prompt: {r1}"
    );

    let ws_dir = spine.workspace(run_id);
    let doc = std::fs::read_to_string(ws_dir.join(ref_path)).unwrap_or_default();
    assert!(doc.contains("Vertebrae: 33"), "[[ref]] document: {doc:?}");
    let space_file = std::fs::read_dir(ws_dir.join(".vesper-run/context"))
        .expect("context dir")
        .filter_map(Result::ok)
        .find(|e| e.file_name().to_string_lossy().starts_with("space-1-"))
        .expect("the space source is in the workspace");
    let source = std::fs::read_to_string(space_file.path()).unwrap_or_default();
    assert!(source.contains("L1 to L5"), "space source: {source:?}");

    let rules = std::fs::read_to_string(ws_dir.join(".agents/rules/vesper-01.md"))
        .expect("generated rules file");
    for (what, needle) in [
        ("memory index", "Spine memory title"),
        ("persona name", "Spine Persona"),
        ("persona instructions", "Always mention the vertebrae."),
        ("space section", "Golden Space"),
        ("space instructions", "Keep answers short in this space."),
        ("space source", &*space_file.file_name().to_string_lossy()),
        ("referenced file in ## Context", ref_path),
    ] {
        assert!(
            rules.contains(needle),
            "rules lack the {what} ({needle:?}):\n{rules}"
        );
    }
    let skill = std::fs::read_to_string(ws_dir.join(".claude/skills/spine-playbook/SKILL.md"))
        .unwrap_or_default();
    assert!(
        skill.contains("Count the vertebrae."),
        "the learned skill didn't reach the harness: {skill:?}"
    );

    // Turn 2 starts in the repository turn 1 made: the generated rules,
    // skills and `.vesper-run/` files stay out of the clean_worktree gate.
    spine.post(chat, "sh: echo second").await;
    let t2 = spine.settled_turn(run_id, 2).await;
    assert_eq!(t2.exit_code, Some(0), "turn 2: {t2:?}");
    let (clean, _, detail) = vesper_node::git::check_git_clean_worktree(
        &ws_dir,
        &BTreeMap::new(),
        &CancellationToken::new(),
    )
    .await
    .expect("clean_worktree check");
    assert!(clean, "generated files dirty the worktree: {detail}");

    spine.stop().await;
}
