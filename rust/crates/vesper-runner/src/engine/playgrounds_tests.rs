//! Tests for `playgrounds.rs`.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::header;
use axum::routing::get;
use chrono::{TimeZone, Utc};
use futures_util::future::BoxFuture;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::Service;

use super::*;
use crate::engine::chat_images::tests::running_chat;
use crate::engine::runner_lifecycle::{BackendCaps, Config, Runner};
use crate::engine::sandbox_shared::{
    EmitLogFn, PlaygroundError, PlaygroundProcess, PlaygroundRun, PlaygroundSpec,
    PlaygroundStartError, StepFn,
};
use crate::engine::test_support::{Env, setup};
use crate::store::playgrounds as qp;

/// Test `PlaygroundAuth` accepting a single configured session token.
struct FakeAuth {
    token: String,
}

impl PlaygroundAuth for FakeAuth {
    fn valid_session<'a>(&'a self, token: &'a str) -> BoxFuture<'a, Result<bool, AppError>> {
        let ok = token == self.token;
        Box::pin(async move { Ok(ok) })
    }
}

/// Stands in for container/VM playground execution, routing every process to a
/// local axum test server.
struct FakePlaygrounds {
    app_addr: String,
    st: Mutex<FakePlaygroundsState>,
}

#[derive(Default)]
struct FakePlaygroundsState {
    started: HashMap<Uuid, usize>,
    stopped: HashMap<Uuid, usize>,
    fail: Option<PlaygroundError>,
    pulled: Vec<String>,
}

impl FakePlaygrounds {
    fn new(app_addr: String) -> Self {
        FakePlaygrounds {
            app_addr,
            st: Mutex::new(FakePlaygroundsState::default()),
        }
    }

    fn take_pulled(&self) -> Vec<String> {
        std::mem::take(&mut self.st.lock().unwrap().pulled)
    }
}

impl PlaygroundBackend for FakePlaygrounds {
    fn start_playground<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        pg: PlaygroundRun,
        step: StepFn<'a>,
    ) -> BoxFuture<'a, Result<HashMap<String, String>, PlaygroundStartError>> {
        if let Some(first) = pg.spec.processes.first() {
            step(&format!("Starting {}", first.name));
        }
        let res = {
            let mut st = self.st.lock().unwrap();
            if let Some(err) = st.fail.clone() {
                Err(PlaygroundStartError::Playground(err))
            } else {
                *st.started.entry(pg.id).or_default() += 1;
                let mut addrs = HashMap::new();
                for p in &pg.spec.processes {
                    addrs.insert(p.name.clone(), self.app_addr.clone());
                }
                Ok(addrs)
            }
        };
        Box::pin(async move { res })
    }

    fn stop_playground<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        id: Uuid,
    ) -> BoxFuture<'a, io::Result<()>> {
        *self.st.lock().unwrap().stopped.entry(id).or_default() += 1;
        Box::pin(async { Ok(()) })
    }

    fn running_playgrounds<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
    ) -> BoxFuture<'a, io::Result<Vec<Uuid>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn stack_name(&self) -> String {
        "test".into()
    }

    fn playground_network(&self, id: Uuid) -> String {
        format!("play-{id}")
    }

    fn pull_missing<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        image: &'a str,
    ) -> BoxFuture<'a, io::Result<bool>> {
        self.st.lock().unwrap().pulled.push(image.to_string());
        Box::pin(async { Ok(true) })
    }

    fn read_file<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _id: Uuid,
        _path: &'a str,
    ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(async { Err(io::Error::from(io::ErrorKind::UnexpectedEof)) })
    }

    fn logs<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _id: Uuid,
        _tail: usize,
        _follow: bool,
        _emit: EmitLogFn<'a>,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

async fn free_port() -> u16 {
    let ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    ln.local_addr().unwrap().port()
}

struct PlaygroundRig {
    e: Env,
    runner: Arc<Runner>,
    fake: Arc<FakePlaygrounds>,
    ports: Vec<u16>,
    session_token: String,
    cancel: CancellationToken,
}

async fn setup_playgrounds(port_count: usize, idle_ttl: Duration) -> Option<PlaygroundRig> {
    let e = setup().await?;
    let app_ln = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app_addr = app_ln.local_addr().unwrap().to_string();
    let cancel = CancellationToken::new();
    let app_cancel = cancel.clone();
    tokio::spawn(async move {
        let app = Router::new().fallback(get(|req: axum::extract::Request| async move {
            let cookie = req
                .headers()
                .get(header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            format!("app saw cookie={cookie}")
        }));
        let _ = axum::serve(app_ln, app)
            .with_graceful_shutdown(async move { app_cancel.cancelled().await })
            .await;
    });

    let mut ports = Vec::with_capacity(port_count);
    for _ in 0..port_count {
        ports.push(free_port().await);
    }

    let fake = Arc::new(FakePlaygrounds::new(app_addr));
    let session_token = "test-session-secret-token".to_string();
    let mut cfg = Config {
        playgrounds: PlaygroundConfig {
            ports: ports.clone(),
            host: "127.0.0.1".into(),
            idle_ttl,
            origins: vec!["http://localhost:3000".into()],
        },
        ..e.runner.cfg.clone()
    };
    cfg.id = "test-pg-runner".into();
    let mut r = Runner::new(cfg, e.pool.clone(), Arc::clone(&e.runner.backend));
    r.caps = BackendCaps {
        playground: Some(Arc::clone(&fake) as Arc<dyn PlaygroundBackend>),
        ..BackendCaps::default()
    };
    r.playground_auth = Some(Arc::new(FakeAuth {
        token: session_token.clone(),
    }));
    let runner = Arc::new(r);
    let pg_ctx = Ctx::new(cancel.clone());
    runner.serve_playgrounds(&pg_ctx).await;

    Some(PlaygroundRig {
        e,
        runner,
        fake,
        ports,
        session_token,
        cancel,
    })
}

impl PlaygroundRig {
    async fn start_playground(&self) -> (Playground, RunCtx) {
        self.start_playground_with(PlaygroundSpec {
            processes: vec![PlaygroundProcess {
                name: "web".into(),
                command: "npm run dev".into(),
                port: 3000,
                ..PlaygroundProcess::default()
            }],
            ..PlaygroundSpec::default()
        })
        .await
    }

    async fn start_playground_with(&self, spec: PlaygroundSpec) -> (Playground, RunCtx) {
        let (c, _, chat_id) = running_chat(&self.e, "claude-code").await;
        // Ensure workspace directory exists on the fake backend.
        let ws_dir = self.e.runner.backend.workspace_dir(&c.run.id.to_string());
        std::fs::create_dir_all(&ws_dir).unwrap();
        let spec_json = serde_json::to_value(&spec).unwrap();
        let pg = qp::start_chat_playground(
            &self.e.pool,
            &qp::StartChatPlaygroundParams {
                workspace_id: self.e.ws,
                user_id: self.e.me,
                chat_id,
                run_id: Some(c.run.id),
                spec: spec_json,
            },
        )
        .await
        .unwrap()
        .unwrap();
        (pg, c)
    }

    async fn playground(&self, chat_id: Uuid) -> Playground {
        qp::get_chat_playground(&self.e.pool, chat_id, self.e.ws)
            .await
            .unwrap()
            .unwrap()
    }

    async fn tick_and_wait(&self) {
        let ctx = Ctx::new(self.cancel.clone());
        self.runner.tick_playgrounds(&ctx).await;
        self.runner.wait().await;
    }

    async fn get(&self, port: u16, cookie: Option<&str>) -> (u16, String) {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let mut req = client.get(format!("http://127.0.0.1:{port}/"));
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        let resp = req.send().await.unwrap();
        let code = resp.status().as_u16();
        let body = resp.text().await.unwrap();
        (code, body)
    }

    async fn finish(self) {
        self.cancel.cancel();
        self.runner.wait().await;
        self.e.finish().await;
    }
}

// --- StepTimer unit test ---

#[test]
fn step_timer_logs_each_step_and_the_whole_start() {
    for failed in [false, true] {
        let clock = Arc::new(Mutex::new(
            Utc.with_ymd_and_hms(2026, 11, 12, 9, 0, 0).unwrap(),
        ));
        let events = Arc::new(Mutex::new(Vec::<StepLogEvent>::new()));
        let now_clock = Arc::clone(&clock);
        let emit_events = Arc::clone(&events);
        let mut timer = StepTimer::with_hooks(
            Box::new(move || *now_clock.lock().unwrap()),
            Box::new(move |ev| emit_events.lock().unwrap().push(ev)),
        );
        timer.step("Starting postgres");
        *clock.lock().unwrap() += chrono::Duration::seconds(2);
        timer.step("Running setup");
        *clock.lock().unwrap() += chrono::Duration::seconds(5);
        timer.done(failed);

        let got = events.lock().unwrap().clone();
        let last = if failed {
            StepLogEvent::Failed {
                at: "Running setup".into(),
                took: Duration::from_secs(7),
            }
        } else {
            StepLogEvent::Started {
                took: Duration::from_secs(7),
            }
        };
        assert_eq!(
            got,
            vec![
                StepLogEvent::Step {
                    step: "Starting postgres".into(),
                    took: Duration::from_secs(2),
                },
                StepLogEvent::Step {
                    step: "Running setup".into(),
                    took: Duration::from_secs(5),
                },
                last,
            ]
        );
    }
}

// --- Integration tests ---

#[tokio::test]
async fn playground_starts_serves_and_stops() {
    let Some(rig) = setup_playgrounds(1, Duration::ZERO).await else {
        return;
    };
    let (pg, _) = rig.start_playground().await;
    rig.tick_and_wait().await;
    let running = rig.playground(pg.chat_id).await;
    assert_eq!(running.state, "running");
    assert_eq!(running.port, Some(i32::from(rig.ports[0])));
    assert!(running.started_at.is_some() && running.data_reset_at.is_some());

    let (code, _) = rig.get(rig.ports[0], None).await;
    assert_eq!(code, 401, "without Vesper session");

    let cookie = format!("{SESSION_COOKIE}={}", rig.session_token);
    let (code, body) = rig.get(rig.ports[0], Some(&cookie)).await;
    assert_eq!(code, 200);
    assert!(body.starts_with("app saw cookie="), "{body}");
    assert!(
        !body.contains(&rig.session_token),
        "session cookie leaked: {body}"
    );

    qp::request_playground_action(&rig.e.pool, Some("stop"), pg.chat_id, rig.e.ws)
        .await
        .unwrap();
    rig.tick_and_wait().await;
    let stopped = rig.playground(pg.chat_id).await;
    assert_eq!(stopped.state, "stopped");
    assert_eq!(stopped.port, None);
    assert_eq!(stopped.stop_reason, "Stopped");
    assert_eq!(stopped.action, None);

    let (code, _) = rig.get(rig.ports[0], Some(&cookie)).await;
    assert_eq!(code, 503, "after stopping");

    // Start again on the freed port.
    qp::restart_stopped_playground(&rig.e.pool, pg.run_id, pg.chat_id, rig.e.ws)
        .await
        .unwrap();
    rig.tick_and_wait().await;
    assert_eq!(rig.playground(pg.chat_id).await.state, "running");
    let (code, _) = rig.get(rig.ports[0], Some(&cookie)).await;
    assert_eq!(code, 200);
    rig.finish().await;
}

#[tokio::test]
async fn playground_reset_starts_fresh_on_the_same_port() {
    let Some(rig) = setup_playgrounds(1, Duration::ZERO).await else {
        return;
    };
    let (pg, _) = rig.start_playground().await;
    rig.tick_and_wait().await;
    let before = rig.playground(pg.chat_id).await;
    tokio::time::sleep(Duration::from_millis(10)).await;

    qp::request_playground_action(&rig.e.pool, Some("reset"), pg.chat_id, rig.e.ws)
        .await
        .unwrap();
    rig.tick_and_wait().await;
    let after = rig.playground(pg.chat_id).await;
    assert_eq!(after.state, "running");
    assert_eq!(after.action, None);
    assert_eq!(after.port, before.port);
    assert_eq!(after.started_at, before.started_at);
    assert!(after.data_reset_at > before.data_reset_at);
    assert_eq!(rig.fake.st.lock().unwrap().started[&pg.id], 2);
    rig.finish().await;
}

#[tokio::test]
async fn playground_failure_keeps_the_log_and_frees_the_port() {
    let Some(rig) = setup_playgrounds(1, Duration::ZERO).await else {
        return;
    };
    rig.fake.st.lock().unwrap().fail = Some(PlaygroundError {
        msg: "setup exited with code 1".into(),
        log: "migrate: relation already exists".into(),
    });
    let (pg, _) = rig.start_playground().await;
    rig.tick_and_wait().await;
    let failed = rig.playground(pg.chat_id).await;
    assert_eq!(failed.state, "failed");
    assert_eq!(failed.error.as_deref(), Some("setup exited with code 1"));
    assert_eq!(failed.error_log, "migrate: relation already exists");
    assert_eq!(failed.port, None);

    // The port went back: another playground can start on it.
    rig.fake.st.lock().unwrap().fail = None;
    let (other, _) = rig.start_playground().await;
    rig.tick_and_wait().await;
    assert_eq!(rig.playground(other.chat_id).await.state, "running");
    rig.finish().await;
}

#[tokio::test]
async fn playground_without_a_free_port_is_refused() {
    let Some(rig) = setup_playgrounds(1, Duration::ZERO).await else {
        return;
    };
    let (first, _) = rig.start_playground().await;
    rig.tick_and_wait().await;
    assert_eq!(rig.playground(first.chat_id).await.state, "running");

    let (second, _) = rig.start_playground().await;
    rig.tick_and_wait().await;
    let refused = rig.playground(second.chat_id).await;
    assert_eq!(refused.state, "failed");
    assert!(
        refused
            .error
            .as_deref()
            .unwrap_or("")
            .contains("in use (1)")
    );
    rig.finish().await;
}

#[tokio::test]
async fn playground_stops_when_unused() {
    let Some(rig) = setup_playgrounds(1, Duration::from_nanos(1)).await else {
        return;
    };
    let (pg, _) = rig.start_playground().await;
    rig.tick_and_wait().await;
    assert_eq!(rig.playground(pg.chat_id).await.state, "running");

    tokio::time::sleep(Duration::from_millis(5)).await;
    let ctx = Ctx::new(rig.cancel.clone());
    rig.runner.sweep_playgrounds(&ctx).await;
    let p = rig.playground(pg.chat_id).await;
    assert_eq!(p.state, "stopped");
    assert_eq!(p.stop_reason, "Stopped after 1 min unused");
    assert!(p.last_used_at.is_some());
    rig.finish().await;
}

#[tokio::test]
async fn chat_turns_reach_their_running_playground() {
    let Some(rig) = setup_playgrounds(1, Duration::ZERO).await else {
        return;
    };
    let (pg, c) = rig.start_playground().await;
    rig.tick_and_wait().await;
    assert_eq!(rig.playground(pg.chat_id).await.state, "running");

    let mut env = HashMap::new();
    let mut sensitive = HashMap::new();
    let ctx = Ctx::new(rig.cancel.clone());
    let nets = rig
        .runner
        .turn_playground(&ctx, &c, &mut env, &mut sensitive)
        .await;
    assert_eq!(nets, vec![format!("play-{}", pg.id)]);
    let want_url = format!("http://{PLAYGROUND_HOST}:{}", rig.ports[0]);
    assert_eq!(
        env.get("PLAYGROUND_URL").map(String::as_str),
        Some(want_url.as_str())
    );
    let tok = env.get("PLAYGROUND_TOKEN").cloned().unwrap_or_default();
    assert_eq!(tok.len(), 48);
    assert_eq!(sensitive.get("PLAYGROUND_TOKEN"), Some(&tok));
    let enter = env.get("PLAYGROUND_ENTER_URL").cloned().unwrap_or_default();
    assert_eq!(
        enter,
        format!("{want_url}{RESERVED_PREFIX}/enter?token={tok}")
    );
    rig.finish().await;
}

#[tokio::test]
async fn runner_pulls_recent_playground_images() {
    let Some(rig) = setup_playgrounds(1, Duration::ZERO).await else {
        return;
    };
    let (pg, _) = rig
        .start_playground_with(PlaygroundSpec {
            services: vec![
                Service {
                    name: "postgres".into(),
                    image: "postgres:17-alpine".into(),
                    ..Service::default()
                },
                Service {
                    name: "s3".into(),
                    image: "chrislusf/seaweedfs:4.48".into(),
                    ..Service::default()
                },
                Service {
                    name: "replica".into(),
                    image: "postgres:17-alpine".into(),
                    ..Service::default()
                },
            ],
            processes: vec![PlaygroundProcess {
                name: "web".into(),
                command: "npm run dev".into(),
                port: 3000,
                ..PlaygroundProcess::default()
            }],
            ..PlaygroundSpec::default()
        })
        .await;
    rig.tick_and_wait().await;
    assert_eq!(rig.playground(pg.chat_id).await.state, "running");

    rig.fake.take_pulled();
    let ctx = Ctx::new(rig.cancel.clone());
    rig.runner
        .pull_playground_images(&ctx, rig.fake.as_ref())
        .await;
    assert_eq!(
        rig.fake.take_pulled(),
        vec!["chrislusf/seaweedfs:4.48", "postgres:17-alpine"]
    );

    sqlx::query("UPDATE playgrounds SET stack = 'another-install' WHERE id = $1")
        .bind(pg.id)
        .execute(&rig.e.pool)
        .await
        .unwrap();
    rig.runner
        .pull_playground_images(&ctx, rig.fake.as_ref())
        .await;
    assert!(rig.fake.take_pulled().is_empty());
    rig.finish().await;
}

#[tokio::test]
async fn playground_host_acquire_and_release_custom_port() {
    let Some(rig) = setup_playgrounds(1, Duration::ZERO).await else {
        return;
    };
    let host = rig.runner.playground_host().expect("host");
    let key = Uuid::new_v4();
    let custom = Router::new().fallback(get(|| async { "custom-pty" }));
    let port = host.acquire_port(key, custom).expect("port");
    assert_eq!(port, rig.ports[0]);
    let (code, body) = rig.get(port, None).await;
    assert_eq!((code, body.as_str()), (200, "custom-pty"));
    host.release_port(key);
    let (code, _) = rig.get(port, None).await;
    assert_eq!(code, 503);
    rig.finish().await;
}

#[tokio::test]
async fn node_launch_starts_resets_and_stops_without_the_tick_loop() {
    let Some(rig) = setup_playgrounds(1, Duration::ZERO).await else {
        return;
    };
    let ctx = Ctx::new(rig.cancel.clone());
    let (pg, _) = rig.start_playground().await;

    let port = rig
        .runner
        .launch_playground_for_node(&ctx, rig.e.ws, pg.chat_id, false)
        .await
        .expect("launch");
    assert_eq!(port, rig.ports[0]);
    let running = rig.playground(pg.chat_id).await;
    assert_eq!(running.state, "running");
    assert_eq!(running.port, Some(i32::from(port)));
    assert_eq!(rig.fake.st.lock().unwrap().started.get(&pg.id), Some(&1));
    let cookie = format!("{SESSION_COOKIE}={}", rig.session_token);
    assert_eq!(rig.get(port, Some(&cookie)).await.0, 200);

    let again = rig
        .runner
        .launch_playground_for_node(&ctx, rig.e.ws, pg.chat_id, true)
        .await
        .expect("reset");
    assert_eq!(again, port);
    assert_eq!(rig.fake.st.lock().unwrap().started.get(&pg.id), Some(&2));

    rig.runner
        .stop_playground_for_node(&ctx, rig.e.ws, pg.chat_id)
        .await
        .expect("stop");
    let stopped = rig.playground(pg.chat_id).await;
    assert_eq!((stopped.state.as_str(), stopped.port), ("stopped", None));
    assert_eq!(rig.get(port, Some(&cookie)).await.0, 503);

    // Start again from stopped reuses the freed port.
    let restarted = rig
        .runner
        .launch_playground_for_node(&ctx, rig.e.ws, pg.chat_id, false)
        .await
        .expect("restart");
    assert_eq!(restarted, port);
    rig.finish().await;
}

#[tokio::test]
async fn node_launch_failure_is_reported_and_recorded_not_claimed_running() {
    let Some(rig) = setup_playgrounds(1, Duration::ZERO).await else {
        return;
    };
    let ctx = Ctx::new(rig.cancel.clone());
    rig.fake.st.lock().unwrap().fail = Some(PlaygroundError {
        msg: "setup exited with code 1".into(),
        log: "boom".into(),
    });
    let (pg, _) = rig.start_playground().await;
    let err = rig
        .runner
        .launch_playground_for_node(&ctx, rig.e.ws, pg.chat_id, false)
        .await
        .expect_err("must fail");
    assert_eq!(err, "setup exited with code 1");
    let failed = rig.playground(pg.chat_id).await;
    assert_eq!(failed.state, "failed");
    assert_eq!(failed.error_log, "boom");
    assert_eq!(failed.port, None);
    rig.finish().await;
}
