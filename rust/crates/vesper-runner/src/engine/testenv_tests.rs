//! Ports of Go's `testenv_test.go`, plus the recipe's storage at the
//! database boundary.

use std::collections::HashMap;
use std::io;

use futures_util::future::BoxFuture;
use serde_json::json;

use super::*;
use crate::engine::backend::{ProcessReader, ProcessWriter};
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::{runs as qs, test_environments as qt};

const REPO: &str = "https://github.com/acme/app.git";

// The setup snippet runs in the checkout and reports the files inference
// reads, which the runner strips from the log.
#[test]
fn test_files_script_reports_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let write = |p: &str, body: &str| {
        let path = dir.path().join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    write(".github/workflows/ci.yml", "jobs: {}\n");
    write("docker-compose.yml", "services: {}\n");
    write("README.md", "not read");
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("echo before; {}echo after", test_files_script()))
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let (log, files) = take_test_files(&String::from_utf8_lossy(&out.stdout));
    assert!(!log.contains(TEST_FILES_PREFIX) && log.contains("before") && log.contains("after"));
    let files = files.unwrap();
    assert_eq!(files.len(), 2, "{files:?}");
    assert_eq!(files[".github/workflows/ci.yml"], b"jobs: {}\n");
    assert!(files.contains_key("docker-compose.yml"));
}

#[test]
fn take_test_files_strips_the_line() {
    let (log, files) = take_test_files("a\nVESPER_TEST_FILES={\"go.mod\":\"module x\"}\nb");
    assert_eq!(log, "a\nb");
    assert_eq!(files.unwrap()["go.mod"], b"module x");
    let (log, files) = take_test_files("VESPER_TEST_FILES=not json\nc");
    assert_eq!(log, "c");
    assert!(files.is_none());
}

/// A coding chat's run attached to [`REPO`], as a turn sees it.
async fn coding_chat(e: &Env) -> RunCtx {
    let input = ChatInput {
        title: "Tests".into(),
        message: Some(ChatMessageInput {
            body: "hello".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    let mut c = e.runner.load(chat.current_run_id.unwrap()).await.unwrap();
    c.chat_repo_at_start = Some(REPO.into());
    c
}

async fn lifecycle_states(e: &Env, c: &RunCtx) -> Vec<serde_json::Value> {
    qs::list_run_events(&e.pool, c.run.id, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|ev| ev.r#type == "lifecycle")
        .map(|ev| ev.payload)
        .collect()
}

// The first recipe comes from the files setup reported; a later inference
// doesn't replace it, and a recipe the rules refuse is known but empty.
#[tokio::test]
async fn infers_a_first_recipe_once() {
    let Some(e) = setup().await else { return };
    let c = coding_chat(&e).await;
    let repo = e.runner.test_env_repo(&e.ctx, &c).await;
    assert_eq!(repo, "github.com/acme/app");
    assert!(!e.runner.load_test_env(&e.ctx, &c, &repo).await.1);

    let ci = "jobs:\n  t:\n    services:\n      redis:\n        image: redis:7\n";
    let files = HashMap::from([(
        ".github/workflows/ci.yml".to_string(),
        ci.as_bytes().to_vec(),
    )]);
    e.runner
        .infer_test_env(&e.ctx, &c, &repo, Some(&files))
        .await;
    let (rec, found) = e.runner.load_test_env(&e.ctx, &c, &repo).await;
    assert!(found);
    assert_eq!(rec.services.len(), 1);
    assert_eq!(rec.services[0].name, "redis");
    assert_eq!(e.runner.test_env_services(&e.ctx, &c).await, rec.services);
    let events = lifecycle_states(&e, &c).await;
    assert!(
        events.contains(&json!({"state": "test_environment_inferred", "repo": repo, "services": ["redis (redis:7)"]})),
        "{events:?}"
    );

    let other = "jobs:\n  t:\n    services:\n      mysql:\n        image: mysql:8\n";
    let files = HashMap::from([(
        ".github/workflows/ci.yml".to_string(),
        other.as_bytes().to_vec(),
    )]);
    e.runner
        .infer_test_env(&e.ctx, &c, &repo, Some(&files))
        .await;
    assert_eq!(
        e.runner.load_test_env(&e.ctx, &c, &repo).await.0.services[0].name,
        "redis"
    );

    let bad = json!({"nix_packages": ["nixpkgs#x'; rm -rf /"]});
    qt::save_learned_test_environment(&e.pool, c.run.workspace_id, &repo, &bad, None)
        .await
        .unwrap();
    assert_eq!(
        e.runner.load_test_env(&e.ctx, &c, &repo).await,
        (Recipe::default(), true)
    );
    e.finish().await;
}

/// A finished turn whose Nix profile holds `manifest`.
struct ManifestProc(Option<Vec<u8>>);

impl Process for ManifestProc {
    fn take_stdin(&self) -> Option<ProcessWriter> {
        None
    }
    fn take_stdout(&self) -> Option<ProcessReader> {
        None
    }
    fn take_stderr(&self) -> Option<ProcessReader> {
        None
    }
    fn interrupt(&self) -> io::Result<()> {
        Ok(())
    }
    fn kill(&self) -> io::Result<()> {
        Ok(())
    }
    fn wait(&self) -> BoxFuture<'_, io::Result<i32>> {
        Box::pin(async { Ok(0) })
    }
    fn nix_manifest(&self) -> Option<Vec<u8>> {
        self.0.clone()
    }
}

// What agents install joins the recipe, once, and the timeline says what
// was new.
#[tokio::test]
async fn learns_installed_packages() {
    let Some(e) = setup().await else { return };
    let c = coding_chat(&e).await;
    let repo = e.runner.test_env_repo(&e.ctx, &c).await;
    let manifest = br#"{"version":3,"elements":{
        "jq":{"attrPath":"legacyPackages.x86_64-linux.jq","originalUrl":"flake:nixpkgs"},
        "pb":{"attrPath":"legacyPackages.x86_64-linux.protobuf","originalUrl":"flake:nixpkgs"}}}"#;
    qt::save_learned_test_environment(
        &e.pool,
        c.run.workspace_id,
        &repo,
        &json!({"nix_packages": ["nixpkgs#jq"]}),
        None,
    )
    .await
    .unwrap();

    e.runner
        .learn_test_env(&e.ctx, &c, &ManifestProc(None))
        .await;
    e.runner
        .learn_test_env(&e.ctx, &c, &ManifestProc(Some(manifest.to_vec())))
        .await;
    e.runner
        .learn_test_env(&e.ctx, &c, &ManifestProc(Some(manifest.to_vec())))
        .await;

    let row = qt::get_test_environment(&e.pool, c.run.workspace_id, &repo)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.recipe,
        json!({"nix_packages": ["nixpkgs#jq", "nixpkgs#protobuf"]})
    );
    assert_eq!(row.learned_from_run_id, Some(c.run.id));
    let learned: Vec<_> = lifecycle_states(&e, &c)
        .await
        .into_iter()
        .filter(|p| p["state"] == "test_environment_learned")
        .collect();
    assert_eq!(
        learned,
        [
            json!({"state": "test_environment_learned", "repo": repo, "nix_packages": ["nixpkgs#protobuf"]})
        ]
    );
    e.finish().await;
}

// A stored recipe that doesn't decode keeps its services: learning skips it
// rather than overwriting it with only the packages.
#[tokio::test]
async fn learning_leaves_an_undecodable_recipe_alone() {
    let Some(e) = setup().await else { return };
    let c = coding_chat(&e).await;
    let repo = e.runner.test_env_repo(&e.ctx, &c).await;
    let stored =
        json!({"services": [{"name": "db", "image": "postgres:17"}], "nix_packages": "not-a-list"});
    qt::save_learned_test_environment(&e.pool, c.run.workspace_id, &repo, &stored, None)
        .await
        .unwrap();
    let manifest = br#"{"version":3,"elements":{
        "jq":{"attrPath":"legacyPackages.x86_64-linux.jq","originalUrl":"flake:nixpkgs"}}}"#;
    e.runner
        .learn_test_env(&e.ctx, &c, &ManifestProc(Some(manifest.to_vec())))
        .await;
    let row = qt::get_test_environment(&e.pool, c.run.workspace_id, &repo)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.recipe, stored);
    e.finish().await;
}
