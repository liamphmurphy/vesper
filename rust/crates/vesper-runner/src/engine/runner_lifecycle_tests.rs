//! Ports of Go's runner lifecycle tests: `runner_idle_test.go`
//! (TestRunnerAdaptivePollIntervals, TestClassifyRunnerNotify),
//! `runner_test.go` (TestHeartbeatAppliesAndLiftsSlotLimit),
//! `recover_test.go` and `shutdown_test.go`.

use std::io;
use std::sync::atomic::AtomicBool;

use futures_util::future::BoxFuture;
use sqlx::postgres::PgPoolOptions;
use tokio::sync::Notify;

use super::*;
use crate::engine::backend::{ExecSpec, Fake, Process, ProcessReader};
use crate::engine::outbox::OutboxFile;
use crate::engine::test_support::setup;
use crate::engine::videofiles::{VideoFile, VideoFilesRequest};
use crate::store::{runner as qr, runs as qs};

/// A runner whose pool never connects, for tests that touch no database.
fn offline_runner(cfg: Config) -> Runner {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://offline.invalid/none")
        .expect("lazy pool");
    Runner::new(cfg, pool, Arc::new(Fake::default()))
}

#[test]
fn runner_adaptive_poll_intervals() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _g = rt.enter();
    let r = offline_runner(Config::default());
    let (active, idle) = r.poll_intervals();
    assert_eq!(
        (active, idle),
        (Duration::from_secs(1), Duration::from_secs(30)),
        "defaults"
    );
    assert_eq!(
        r.next_poll_interval(active, idle),
        active,
        "with listener down"
    );
    r.set_listener_up(true);
    assert_eq!(
        r.next_poll_interval(active, idle),
        idle,
        "when idle + listener up"
    );
    r.slots().active = 1;
    assert_eq!(
        r.next_poll_interval(active, idle),
        active,
        "with active run"
    );
    r.slots().active = 0;
    r.usage_checks.store(1, Ordering::SeqCst);
    assert_eq!(
        r.next_poll_interval(active, idle),
        active,
        "with usage check in flight"
    );
    r.usage_checks.store(0, Ordering::SeqCst);
    assert_eq!(r.next_poll_interval(active, idle), idle, "back to idle");

    // An explicit short poll (e.g. in tests) keeps idle equal to it unless
    // idle_poll is set.
    let fast = offline_runner(Config {
        poll: Duration::from_millis(25),
        ..Config::default()
    });
    assert_eq!(
        fast.poll_intervals(),
        (Duration::from_millis(25), Duration::from_millis(25)),
        "explicit poll"
    );
}

#[test]
fn local_lease_skip_check_respects_register_and_unregister() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _g = rt.enter();

    let chat_id = Uuid::new_v4();
    let without_leases = offline_runner(Config::default());
    assert!(!without_leases.is_locally_leased(chat_id));

    let leases = Arc::new(vesper_realtime::local_lease::LocalLeaseCoordinator::default());
    let runner = offline_runner(Config::default()).with_local_leases(Arc::clone(&leases));
    assert!(!runner.is_locally_leased(chat_id));

    let handle = leases
        .register(
            chat_id,
            vesper_realtime::local_lease::LocalRunnerInfo {
                runner_id: "tui-local-1".into(),
                cwd: "/workspace".into(),
                git_root: Some("/workspace".into()),
                hostname: "mbp".into(),
                backends: vec!["claude".into()],
            },
        )
        .expect("register lease");
    assert!(runner.is_locally_leased(chat_id));

    let orphaned = leases.unregister(chat_id, &handle.lease_id);
    assert!(orphaned.is_empty());
    assert!(!runner.is_locally_leased(chat_id));
}

#[test]
fn classify_runner_notify_cases() {
    let cases = [
        ("vesper_work", "sign_in", true, false, false),
        ("vesper_work", "model_listing", true, false, false),
        ("vesper_work", "usage_check", true, false, false),
        ("vesper_work", "dev_workspace", true, false, false),
        ("vesper_work", "scheduled_task", false, true, false),
        ("vesper_work", "slot_limit", false, false, true),
        ("vesper_work", "knowledge_import", false, false, false),
        (
            "vesper_changes",
            r#"{"type":"run.updated","ids":["1"]}"#,
            true,
            true,
            false,
        ),
        (
            "vesper_changes",
            r#"{"type":"chat.updated","ids":["1"]}"#,
            true,
            false,
            false,
        ),
        (
            "vesper_changes",
            r#"{"type":"playground.updated","ids":["1"]}"#,
            true,
            false,
            false,
        ),
        (
            "vesper_changes",
            r#"{"type":"ticket.updated","ids":["1"]}"#,
            false,
            false,
            false,
        ),
    ];
    for (channel, payload, tick, sched, cap) in cases {
        assert_eq!(
            classify_runner_notify(channel, payload),
            (tick, sched, cap),
            "classify_runner_notify({channel:?}, {payload:?})"
        );
    }
}

#[tokio::test]
async fn heartbeat_applies_and_lifts_slot_limit() {
    let Some(e) = setup().await else { return };
    e.runner.heartbeat(&e.ctx).await;
    assert_eq!(
        e.runner.capacity(),
        2,
        "uncapped capacity, want max_concurrent 2"
    );
    qr::set_runner_slot_limit(&e.pool, Some(1)).await.unwrap();
    e.runner.heartbeat(&e.ctx).await;
    assert_eq!(e.runner.capacity(), 1, "capped capacity");
    // A cap above max_concurrent never raises it.
    qr::set_runner_slot_limit(&e.pool, Some(10)).await.unwrap();
    e.runner.heartbeat(&e.ctx).await;
    assert_eq!(e.runner.capacity(), 2, "cap above max");
    qr::set_runner_slot_limit(&e.pool, None).await.unwrap();
    e.runner.heartbeat(&e.ctx).await;
    assert_eq!(e.runner.capacity(), 2, "lifted capacity");
    e.finish().await;
}

const OTHER_LIVE: &str = "INSERT INTO runners (id, backend, max_concurrent, running, version) VALUES ('other-live', 'fake', 1, 1, 'test')";

async fn insert_run(e: &crate::engine::test_support::Env, agent: Uuid, runner_id: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose, runner_id)
         VALUES ($1,$2,'managed','running','{}','codex','test','workflow',$3) RETURNING id",
    )
    .bind(e.ws)
    .bind(agent)
    .bind(runner_id)
    .fetch_one(&e.pool)
    .await
    .unwrap()
}

// A restarted runner gets a new host-pid id: recover must still requeue turns
// left running by a runner that stopped heartbeating, but not a live one's.
#[tokio::test]
async fn recover_reclaims_dead_runners_turns() {
    let Some(e) = setup().await else { return };
    sqlx::query(OTHER_LIVE).execute(&e.pool).await.unwrap();
    let agent = e.assistant().await;
    let mut turns = Vec::new();
    for runner_id in ["gone-host-1234", "other-live"] {
        let run = insert_run(&e, agent.id, runner_id).await;
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, status, process_started_at) VALUES ($1, 1, 'start', 'running', now()) RETURNING id",
        )
        .bind(run)
        .fetch_one(&e.pool)
        .await
        .unwrap();
        turns.push(id);
    }
    let (dead, live) = (turns[0], turns[1]);
    e.runner.recover(&e.ctx).await.unwrap();
    let status = |id: Uuid| {
        let pool = e.pool.clone();
        async move {
            sqlx::query_scalar::<_, String>("SELECT status FROM run_turns WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(status(dead).await, "pending", "dead runner's turn");
    assert_eq!(status(live).await, "running", "live runner's turn");
    e.finish().await;
}

// Runs an older runner stranded (running, their turn finished, nothing
// queued) get a resume turn; a live runner's run between turns is left
// alone.
#[tokio::test]
async fn recover_resumes_stranded_runs() {
    let Some(e) = setup().await else { return };
    sqlx::query(OTHER_LIVE).execute(&e.pool).await.unwrap();
    let agent = e.assistant().await;
    let mut runs = Vec::new();
    for runner_id in ["gone-host-1234", "other-live"] {
        let run = insert_run(&e, agent.id, runner_id).await;
        sqlx::query(
            "INSERT INTO run_turns (run_id, seq, trigger, status, process_started_at, ended_at, exit_code) VALUES ($1, 1, 'start', 'done', now(), now(), 137)",
        )
        .bind(run)
        .execute(&e.pool)
        .await
        .unwrap();
        runs.push(run);
    }
    let (dead, live) = (runs[0], runs[1]);
    e.runner.recover(&e.ctx).await.unwrap();
    let ts = qs::list_turns(&e.pool, dead).await.unwrap();
    assert!(
        ts.len() == 2
            && ts[1].status == "pending"
            && ts[1].input_message == STRANDED_RESUME_MESSAGE,
        "dead runner's stranded run: {ts:?}"
    );
    let ts = qs::list_turns(&e.pool, live).await.unwrap();
    assert_eq!(ts.len(), 1, "live runner's run got another turn");
    // Recover is idempotent: the resume turn is pending, so no second one.
    e.runner.recover(&e.ctx).await.unwrap();
    let ts = qs::list_turns(&e.pool, dead).await.unwrap();
    assert_eq!(ts.len(), 2, "second recover queued another turn");
    e.finish().await;
}

/// A backend whose cleanup waits to be released.
struct BlockingCleanup {
    inner: Arc<dyn Backend>,
    cleaning: Arc<Notify>,
    release: Arc<Notify>,
}

impl Backend for BlockingCleanup {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn isolates(&self) -> bool {
        self.inner.isolates()
    }
    fn workspace_dir(&self, run_id: &str) -> String {
        self.inner.workspace_dir(run_id)
    }
    fn ensure_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        self.inner.ensure_workspace(ctx, run_id)
    }
    fn has_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<bool>> {
        self.inner.has_workspace(ctx, run_id)
    }
    fn remove_workspace<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        self.inner.remove_workspace(ctx, run_id)
    }
    fn start<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        spec: ExecSpec,
    ) -> BoxFuture<'a, io::Result<Box<dyn Process>>> {
        self.inner.start(ctx, run_id, spec)
    }
    fn read_outbox<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>> {
        self.inner.read_outbox(ctx, run_id)
    }
    fn remove_outbox<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        names: &'a [String],
    ) -> BoxFuture<'a, io::Result<()>> {
        self.inner.remove_outbox(ctx, run_id, names)
    }
    fn read_video_files<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        req: &'a VideoFilesRequest,
    ) -> BoxFuture<'a, io::Result<Vec<VideoFile>>> {
        self.inner.read_video_files(ctx, run_id, req)
    }
    fn open_workspace_file<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        rel: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, io::Result<(ProcessReader, u64)>> {
        self.inner.open_workspace_file(ctx, run_id, rel, limit)
    }
    fn cleanup<'a>(&'a self, ctx: &'a CancellationToken) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            self.cleaning.notify_one();
            tokio::select! {
                () = self.release.notified() => {}
                () = ctx.cancelled() => return Err(io::Error::other("context canceled")),
            }
            self.inner.cleanup(ctx).await
        })
    }
}

// on_heartbeat must only clear the startup state after the first heartbeat
// row is in Postgres, so GET /api/v1/runner never flashes online=false,
// starting=false.
#[tokio::test(flavor = "multi_thread")]
async fn runner_on_heartbeat_clears_starting_after_registration() {
    let Some(mut e) = setup().await else { return };
    let starting = Arc::new(AtomicBool::new(true));
    let cleaning = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    {
        let r = Arc::get_mut(&mut e.runner).expect("sole runner handle");
        r.backend = Arc::new(BlockingCleanup {
            inner: Arc::clone(&r.backend),
            cleaning: Arc::clone(&cleaning),
            release: Arc::clone(&release),
        });
        let starting = Arc::clone(&starting);
        r.on_heartbeat = Some(Arc::new(move || starting.store(false, Ordering::SeqCst)));
    }

    let cancel = CancellationToken::new();
    let run = {
        let r = Arc::clone(&e.runner);
        let cancel = cancel.clone();
        tokio::spawn(async move { r.run(cancel).await })
    };

    cleaning.notified().await;
    assert!(
        starting.load(Ordering::SeqCst),
        "starting cleared before first heartbeat"
    );
    let rs = qr::live_runners(&e.pool).await.unwrap();
    assert!(
        rs.is_empty(),
        "live runners before heartbeat = {}",
        rs.len()
    );

    release.notify_one();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while starting.load(Ordering::SeqCst) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "on_heartbeat was not called after cleanup finished"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let rs = qr::live_runners(&e.pool).await.unwrap();
    assert!(
        rs.len() == 1 && rs[0].id == "test-runner",
        "live runners right after on_heartbeat = {rs:?}"
    );

    cancel.cancel();
    run.await.unwrap().expect("runner run exit");
    e.finish().await;
}
