//! A Node Link turn's test environment: no services for a run that isn't a
//! coding chat on a repository, the recipe's services for one that is, and a
//! service failure that is reported rather than fatal.

use std::io;
use std::sync::Mutex;

use serde_json::json;
use vesper_harness::agentdef::Service;

use super::*;
use crate::engine::microvm_docker::{ServiceBackend, ServiceNoticeFn};
use crate::engine::sandbox_shared::StopFn as BackendStop;
use crate::engine::test_support::{Env, setup};
use crate::microvm::driver::BoxFuture as DriverFuture;
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::test_environments as qt;

const REPO: &str = "https://github.com/acme/app";

#[derive(Default)]
struct SvcBackend {
    started: Arc<Mutex<Vec<String>>>,
    stopped: Arc<Mutex<usize>>,
}

impl ServiceBackend for SvcBackend {
    fn start_services<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        key: &'a str,
        _services: &'a [Service],
        _notify: Option<&'a ServiceNoticeFn>,
    ) -> DriverFuture<'a, io::Result<(String, BackendStop)>> {
        Box::pin(async move {
            self.started.lock().unwrap().push(key.to_string());
            let stopped = Arc::clone(&self.stopped);
            let stop: BackendStop = Arc::new(move || {
                let stopped = Arc::clone(&stopped);
                Box::pin(async move { *stopped.lock().unwrap() += 1 })
            });
            Ok((format!("net-{key}"), stop))
        })
    }
}

/// A chat run, optionally on [`REPO`], whose workspace has a known recipe.
async fn chat(e: &Env, with_repo: bool) -> Uuid {
    // Chats work in repositories only inside a Space.
    let space: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'Code') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let input = ChatInput {
        title: "Code".into(),
        space_id: Some(space),
        message: Some(ChatMessageInput::with_body("hello".into())),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    if with_repo {
        sqlx::query("UPDATE chat_sessions SET repo_url = $1 WHERE id = $2")
            .bind(REPO)
            .bind(chat.id)
            .execute(&e.pool)
            .await
            .unwrap();
    }
    let r = json!({"services": [{"name": "postgres", "image": "postgres:17-alpine",
        "expose": {"TEST_DATABASE_URL": "postgres://postgres@postgres:5432/postgres"}}]});
    qt::create_inferred_test_environment(
        &e.pool,
        e.ws,
        "github.com/acme/app",
        &r,
        &[".github/workflows/ci.yml".into()],
    )
    .await
    .unwrap();
    chat.current_run_id.unwrap()
}

/// Fails every service start, as a broken recipe image would.
struct FailingSvc;

impl ServiceBackend for FailingSvc {
    fn start_services<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _key: &'a str,
        _services: &'a [Service],
        _notify: Option<&'a ServiceNoticeFn>,
    ) -> DriverFuture<'a, io::Result<(String, BackendStop)>> {
        Box::pin(async { Err(io::Error::other("image pull failed")) })
    }
}

// Every main turn gets its turn environment, as the legacy runner gave every
// turn; one without a repository starts no services and exposes none.
#[tokio::test]
async fn a_run_without_a_repository_starts_no_services() {
    let Some(mut e) = setup().await else { return };
    let (started, stopped) = (Arc::default(), Arc::default());
    {
        let r = Arc::get_mut(&mut e.runner).expect("sole runner handle");
        r.caps.services = Some(Arc::new(SvcBackend {
            started: Arc::clone(&started),
            stopped: Arc::clone(&stopped),
        }));
    }
    let run_id = chat(&e, false).await;
    let key = format!("{run_id}-1");
    let got = e
        .runner
        .prepare_node_turn_environment(&e.ctx.cancel, run_id, &key, &HashMap::new())
        .await;
    assert!(!got.env.contains_key("TEST_DATABASE_URL"));
    assert!(got.networks.is_empty());
    got.environment.expect("turn environment").stop().await;
    let job = e
        .runner
        .start_node_job_environment(&e.ctx.cancel, run_id, &key)
        .await
        .expect("job environment");
    job.stop().await;
    assert!(started.lock().unwrap().is_empty(), "no recipe services");
    e.finish().await;
}

// A recipe whose services fail doesn't fail the turn: it goes on without an
// environment, and the run says why.
#[tokio::test]
async fn a_service_failure_is_reported_not_fatal() {
    let Some(mut e) = setup().await else { return };
    Arc::get_mut(&mut e.runner)
        .expect("sole runner handle")
        .caps
        .services = Some(Arc::new(FailingSvc));
    let run_id = chat(&e, true).await;
    let got = e
        .runner
        .prepare_node_turn_environment(
            &e.ctx.cancel,
            run_id,
            &format!("{run_id}-1"),
            &HashMap::new(),
        )
        .await;
    assert!(got.env.is_empty() && got.networks.is_empty() && got.environment.is_none());
    let failed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_events WHERE run_id = $1 AND type = 'lifecycle' \
         AND payload->>'state' = 'test_environment_failed'",
    )
    .bind(run_id)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(failed, 1);
    e.finish().await;
}

// A coding chat on a repository with a recipe gets what the services expose
// and an environment to stop; a job environment starts its own services.
#[tokio::test]
async fn a_coding_chat_with_a_recipe_gets_its_services() {
    let Some(mut e) = setup().await else { return };
    let (started, stopped) = (Arc::default(), Arc::default());
    {
        let r = Arc::get_mut(&mut e.runner).expect("sole runner handle");
        r.caps.services = Some(Arc::new(SvcBackend {
            started: Arc::clone(&started),
            stopped: Arc::clone(&stopped),
        }));
    }
    let run_id = chat(&e, true).await;
    let c = e.runner.load(run_id).await.unwrap();
    assert!(has_test_environment(&c), "{:?}", c.chat_repo_at_start);
    let key = format!("{run_id}-1");
    let got = e
        .runner
        .prepare_node_turn_environment(&e.ctx.cancel, run_id, &key, &HashMap::new())
        .await;
    assert_eq!(
        got.env["TEST_DATABASE_URL"],
        "postgres://postgres@postgres:5432/postgres"
    );
    assert_eq!(got.networks, vec![format!("net-{key}")]);
    got.environment.expect("environment").stop().await;

    let job = e
        .runner
        .start_node_job_environment(&e.ctx.cancel, run_id, "job")
        .await
        .expect("job environment");
    let (exposed, _) = job.service_env(&e.ctx).await.unwrap();
    assert!(exposed.contains_key("TEST_DATABASE_URL"));
    job.stop().await;
    assert_eq!(started.lock().unwrap().len(), 2);
    assert_eq!(*stopped.lock().unwrap(), 2);
    e.finish().await;
}
