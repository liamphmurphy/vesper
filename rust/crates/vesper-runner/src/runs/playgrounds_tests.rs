//! Tests of `playgrounds.go` (the Go suite exercises it through the HTTP and
//! MCP layers; these cover the service and its queries directly).

use std::sync::Arc;

use serde_json::json;
use vesper_db::testdb;

use super::*;
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::models::ChatSession;
use crate::store::runs as q;

/// Accepts specs with at least one process, filling a default route.
struct FakeRules;

impl PlaygroundRules for FakeRules {
    fn validate_spec(&self, spec: &mut Spec) -> Result<(), SpecError> {
        match spec.rest.get("processes") {
            Some(Value::Array(p)) if !p.is_empty() => {}
            _ => return Err(SpecError::Invalid("declare at least one process".into())),
        }
        spec.rest
            .entry("routes")
            .or_insert_with(|| json!([{"path": "/", "process": "web"}]));
        Ok(())
    }

    fn recipe(&self, raw: &Value) -> Option<Recipe> {
        let nix: Vec<String> = serde_json::from_value(raw.get("nix_packages")?.clone()).ok()?;
        Some(Recipe {
            services: serde_json::from_value(raw.get("services")?.clone()).ok(),
            nix_packages: Some(nix),
        })
    }
}

struct Env {
    svc: Service,
    ws: Uuid,
    user: Uuid,
    _db: testdb::TestDb,
}

async fn env() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap();
    let mut svc = Service::new(pool);
    svc.playground_rules = Some(Arc::new(FakeRules));
    Some(Env {
        svc,
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

const REPO: &str = "https://github.com/acme/app.git";

impl Env {
    /// A running chat segment with `REPO` attached and active.
    async fn chat(&self) -> ChatSession {
        let chat = self
            .svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    message: Some(ChatMessageInput {
                        body: "run the app".to_owned(),
                        ..ChatMessageInput::default()
                    }),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, 'app')",
        )
        .bind(chat.id)
        .bind(REPO)
        .execute(&self.svc.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE chat_sessions SET repo_url = $2 WHERE id = $1")
            .bind(chat.id)
            .bind(REPO)
            .execute(&self.svc.pool)
            .await
            .unwrap();
        // Stands in for the runner claiming the turn.
        q::set_run_state(
            &self.svc.pool,
            chat.current_run_id.unwrap(),
            "running",
            None,
            None,
        )
        .await
        .unwrap()
        .unwrap();
        crate::store::chat::get_chat_session(&self.svc.pool, chat.id, self.ws)
            .await
            .unwrap()
            .unwrap()
    }

    fn spec(&self) -> Spec {
        let mut spec = Spec::default();
        spec.rest.insert(
            "processes".into(),
            json!([{"name":"web","command":"run","port":8000}]),
        );
        spec
    }
}

#[test]
fn repo_key_names_a_repository_however_it_is_cloned() {
    for url in [
        "git@github.com:Acme/App.git",
        "https://github.com/acme/app",
        "https://user:tok@github.com/Acme/App.git/",
        "  ssh://git@github.com/acme/app.git ",
    ] {
        assert_eq!(repo_key(url), "github.com/acme/app", "{url}");
    }
}

#[test]
fn spec_round_trips_unknown_fields_and_omits_empty_lists() {
    let raw = json!({"processes":[{"name":"w"}],"env":{"A":"b"},"openapi":"api.yaml","openapi_inferred":true});
    let spec: Spec = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(spec.openapi, "api.yaml");
    assert!(spec.services.is_none());
    assert_eq!(serde_json::to_value(&spec).unwrap(), raw);
    let with_empty: Spec =
        serde_json::from_value(json!({"services":[],"nix_packages":[]})).unwrap();
    assert!(with_empty.services.is_some());
    assert_eq!(serde_json::to_value(&with_empty).unwrap(), json!({}));
}

#[tokio::test]
async fn playground_lifecycle() {
    let Some(e) = env().await else { return };
    let chat = e.chat().await;
    let run = chat.current_run_id.unwrap();
    let p = &e.svc.pool;

    // No playground yet.
    let err = e.svc.playground_for_run(e.ws, run).await.unwrap_err();
    assert!(matches!(err, AppError::Conflict { .. }), "{err:?}");
    let err = e
        .svc
        .playground_action(e.ws, chat.id, PLAYGROUND_STOP)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound), "{err:?}");
    let err = e
        .svc
        .playground_action(e.ws, chat.id, PLAYGROUND_START)
        .await
        .unwrap_err();
    assert!(
        matches!(err, AppError::NotFound),
        "nothing saved to start: {err:?}"
    );
    assert!(e.svc.saved_playground_spec(&chat).await.unwrap().is_none());

    // The repository's test environment fills what the spec leaves out.
    sqlx::query(
        "INSERT INTO test_environments (workspace_id, repo, recipe) VALUES ($1, $2, $3)",
    )
    .bind(e.ws)
    .bind(repo_key(REPO))
    .bind(json!({"services":[{"name":"db","image":"postgres:17"}],"nix_packages":["nixpkgs#protobuf"]}))
    .execute(p)
    .await
    .unwrap();

    let pg = e
        .svc
        .start_chat_playground(e.ws, run, e.spec())
        .await
        .unwrap();
    assert_eq!(pg.state, "starting");
    assert_eq!(pg.chat_id, chat.id);
    assert_eq!(pg.run_id, Some(run));
    assert_eq!(pg.spec["repository"], REPO);
    assert_eq!(pg.spec["directory"], "app");
    assert_eq!(pg.spec["services"][0]["name"], "db");
    assert_eq!(pg.spec["nix_packages"], json!(["nixpkgs#protobuf"]));
    assert_eq!(pg.spec["routes"][0]["path"], "/");

    // The spec is kept for the repository, without the chat's directory.
    let saved = e.svc.saved_playground_spec(&chat).await.unwrap().unwrap();
    assert_eq!(saved.directory, "app");
    assert_eq!(saved.services.as_ref().unwrap()[0].name, "db");
    let stored: Value = sqlx::query_scalar("SELECT spec FROM playground_specs WHERE repo = $1")
        .bind(repo_key(REPO))
        .fetch_one(p)
        .await
        .unwrap();
    assert!(stored.get("directory").is_none());

    // Starting again while starting restarts it with the new spec.
    let pg = e
        .svc
        .start_chat_playground(e.ws, run, e.spec())
        .await
        .unwrap();
    assert_eq!(pg.action.as_deref(), Some("restart"));
    assert_eq!(e.svc.playground_for_run(e.ws, run).await.unwrap().id, pg.id);

    // An OpenAPI document the persona inferred stays with this chat only.
    let pg = e
        .svc
        .set_playground_openapi(e.ws, run, "docs/api.yaml", true, "abc123")
        .await
        .unwrap();
    assert_eq!(pg.spec["openapi"], "docs/api.yaml");
    assert_eq!(pg.spec["openapi_inferred"], true);
    assert_eq!(pg.spec["openapi_commit"], "abc123");

    // Actions.
    let err = e
        .svc
        .playground_action(e.ws, chat.id, PLAYGROUND_RESET)
        .await
        .unwrap_err();
    assert!(
        matches!(err, AppError::Conflict { .. }),
        "only while running: {err:?}"
    );
    let err = e
        .svc
        .playground_action(e.ws, chat.id, "explode")
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Invalid { .. }), "{err:?}");
    let same = e
        .svc
        .playground_action(e.ws, chat.id, PLAYGROUND_START)
        .await
        .unwrap();
    assert_eq!(same.state, "starting");
    let stopping = e
        .svc
        .playground_action(e.ws, chat.id, PLAYGROUND_STOP)
        .await
        .unwrap();
    assert_eq!(stopping.action.as_deref(), Some("stop"));
    sqlx::query("UPDATE playgrounds SET state = 'running', action = NULL WHERE chat_id = $1")
        .bind(chat.id)
        .execute(p)
        .await
        .unwrap();
    let reset = e
        .svc
        .playground_action(e.ws, chat.id, PLAYGROUND_RESET)
        .await
        .unwrap();
    assert_eq!(reset.action.as_deref(), Some("reset"));

    // Stopped playgrounds restart in the chat's live workspace; stopping an
    // already stopped one is a no-op.
    sqlx::query("UPDATE playgrounds SET state = 'stopped', action = NULL WHERE chat_id = $1")
        .bind(chat.id)
        .execute(p)
        .await
        .unwrap();
    let still = e
        .svc
        .playground_action(e.ws, chat.id, PLAYGROUND_STOP)
        .await
        .unwrap();
    assert_eq!(still.state, "stopped");
    let restarted = e
        .svc
        .playground_action(e.ws, chat.id, PLAYGROUND_START)
        .await
        .unwrap();
    assert_eq!(restarted.state, "starting");
    assert_eq!(restarted.run_id, Some(run));

    // Once the segment ended its workspace is gone.
    sqlx::query("UPDATE playgrounds SET state = 'stopped' WHERE chat_id = $1")
        .bind(chat.id)
        .execute(p)
        .await
        .unwrap();
    q::set_run_state(p, run, "completed", None, None)
        .await
        .unwrap()
        .unwrap();
    let err = e
        .svc
        .playground_action(e.ws, chat.id, PLAYGROUND_START)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("cleaned up"), "{err}");

    // A first playground starts from the saved spec without an agent turn.
    sqlx::query("DELETE FROM playgrounds WHERE chat_id = $1")
        .bind(chat.id)
        .execute(p)
        .await
        .unwrap();
    sqlx::query("UPDATE runs SET state = 'waiting' WHERE id = $1")
        .bind(run)
        .execute(p)
        .await
        .unwrap();
    let started = e
        .svc
        .playground_action(e.ws, chat.id, PLAYGROUND_START)
        .await
        .unwrap();
    assert_eq!(started.state, "starting");
    assert_eq!(started.spec["directory"], "app");
}

#[tokio::test]
async fn start_chat_playground_checks() {
    let Some(e) = env().await else { return };
    let chat = e.chat().await;
    let run = chat.current_run_id.unwrap();

    // An invalid spec names the rule it broke.
    let err = e
        .svc
        .start_chat_playground(e.ws, run, Spec::default())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AppError::Invalid { field, message } if field == "spec" && message == "declare at least one process"),
        "{err:?}"
    );

    // A repository must be attached first.
    let mut spec = e.spec();
    spec.repository = "acme/other".into();
    let err = e
        .svc
        .start_chat_playground(e.ws, run, spec)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AppError::Invalid { field, .. } if field == "repository"),
        "{err:?}"
    );
    // ... and an attached one is found by its canonical URL.
    let mut spec = e.spec();
    spec.repository = "acme/app".into();
    e.svc.start_chat_playground(e.ws, run, spec).await.unwrap();

    // Only a running chat segment can start one.
    q::set_run_state(&e.svc.pool, run, "waiting", None, None)
        .await
        .unwrap()
        .unwrap();
    let err = e
        .svc
        .start_chat_playground(e.ws, run, e.spec())
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Conflict { .. }), "{err:?}");

    // Without the playground domain the feature is off.
    let off = Service::new(e.svc.pool.clone());
    let err = off
        .start_chat_playground(e.ws, run, e.spec())
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Conflict { .. }), "{err:?}");
    assert!(off.saved_playground_spec(&chat).await.unwrap().is_none());
}
